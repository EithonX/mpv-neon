use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq)]
pub struct Chapter {
    pub title: String,
    pub start_secs: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkipInterval {
    pub label: String,
    pub start_secs: f64,
    pub end_secs: f64,
}

pub fn detect_chapter_skips(chapters: &[Chapter], duration_secs: f64) -> Vec<SkipInterval> {
    let mut intervals = Vec::new();
    for (idx, chap) in chapters.iter().enumerate() {
        let Some(label) = classify_skip_chapter(&chap.title) else {
            continue;
        };
        let end_secs = chapters
            .get(idx + 1)
            .map(|next| next.start_secs)
            .unwrap_or(duration_secs);
        let span = end_secs - chap.start_secs;
        if chap.start_secs >= 0.0
            && end_secs <= duration_secs
            && duration_secs.is_finite()
            && (15.0..=210.0).contains(&span)
        {
            intervals.push(SkipInterval {
                label: label.to_string(),
                start_secs: chap.start_secs,
                end_secs,
            });
        }
    }
    intervals
}

fn classify_skip_chapter(title: &str) -> Option<&'static str> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return None;
    }
    let low = trimmed.to_ascii_lowercase();
    if low == "op"
        || low == "opening"
        || low.starts_with("opening ")
        || low.contains("opening theme")
        || low == "intro"
        || low.starts_with("intro ")
        || trimmed.contains("オープニング")
    {
        return Some("Skip Opening");
    }
    if low == "ed"
        || low == "ending"
        || low.starts_with("ending ")
        || low.contains("ending theme")
        || low == "outro"
        || low == "credits"
        || low == "end credits"
        || trimmed.contains("エンディング")
    {
        return Some("Skip Ending");
    }
    if low == "recap" || low.starts_with("recap ") || trimmed.contains("前回") {
        return Some("Skip Recap");
    }
    if low == "preview" || low.starts_with("next episode") || trimmed.contains("次回予告") {
        return Some("Skip Preview");
    }
    None
}

/// Parses anime release filenames into `(show_title, episode_number)`.
/// Handles fansub formats (`[Group] Show Name - 05 (1080p).mkv`, `Show Name - 12v2 [1080p].mkv`)
/// and scene formats (`Show.Name.S01E12.1080p.mkv`).
pub fn parse_anime_title_and_episode(filename: &str) -> Option<(String, u32)> {
    let base = filename
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(filename)
        .trim();
    if base.is_empty() {
        return None;
    }

    let stem = match base.rsplit_once('.') {
        Some((left, ext)) if ext.len() <= 5 && ext.chars().all(|c| c.is_ascii_alphanumeric()) => {
            left
        }
        _ => base,
    };

    let cleaned = strip_bracket_groups(stem);
    let normalized = cleaned.replace(['.', '_'], " ");
    let collapsed = collapse_spaces(&normalized);
    if collapsed.is_empty() {
        return None;
    }

    let tokens: Vec<&str> = collapsed.split_whitespace().collect();
    for (i, tok) in tokens.iter().enumerate() {
        if let Some(ep) = parse_season_episode_token(tok) {
            let title = clean_title_tokens(&tokens[..i]);
            if !title.is_empty() {
                return Some((title, ep));
            }
        }
    }

    if let Some(dash_pos) = collapsed.rfind(" - ") {
        let left = collapsed[..dash_pos].trim();
        let right = collapsed[dash_pos + 3..].trim();
        let first_tok = right.split_whitespace().next().unwrap_or("");
        if let Some(ep) = parse_episode_number(first_tok) {
            let title = collapse_spaces(left);
            if !title.is_empty() {
                return Some((title, ep));
            }
        }
    }

    for (i, tok) in tokens.iter().enumerate() {
        let up = tok.to_ascii_uppercase();
        if let Some(rest) = up.strip_prefix("EP").or_else(|| up.strip_prefix('E'))
            && let Some(ep) = parse_episode_number(rest)
        {
            let title = clean_title_tokens(&tokens[..i]);
            if !title.is_empty() {
                return Some((title, ep));
            }
        }
    }

    None
}

fn strip_bracket_groups(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut square = 0usize;
    let mut paren = 0usize;
    for ch in s.chars() {
        match ch {
            '[' => square += 1,
            ']' => square = square.saturating_sub(1),
            '(' => paren += 1,
            ')' => paren = paren.saturating_sub(1),
            _ if square == 0 && paren == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

fn collapse_spaces(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clean_title_tokens(tokens: &[&str]) -> String {
    let joined = tokens.join(" ");
    joined
        .trim_matches(|c: char| c == '-' || c.is_whitespace())
        .to_string()
}

fn parse_season_episode_token(tok: &str) -> Option<u32> {
    let up = tok.to_ascii_uppercase();
    let rest = up.strip_prefix('S')?;
    let e_pos = rest.find('E')?;
    let season_part = &rest[..e_pos];
    let ep_part = &rest[e_pos + 1..];
    if season_part.is_empty() || !season_part.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    parse_episode_number(ep_part)
}

fn parse_episode_number(tok: &str) -> Option<u32> {
    let trimmed = tok.trim();
    if trimmed.is_empty() {
        return None;
    }
    let digits: String = trimmed.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let suffix = &trimmed[digits.len()..];
    if !suffix.is_empty() {
        let low = suffix.to_ascii_lowercase();
        let valid_rev = low
            .strip_prefix('v')
            .is_some_and(|r| !r.is_empty() && r.chars().all(|c| c.is_ascii_digit()));
        if !valid_rev {
            return None;
        }
    }
    let num = digits.parse::<u32>().ok()?;
    if num > 0 && num < 5000 {
        Some(num)
    } else {
        None
    }
}

#[derive(Debug, Deserialize)]
struct AniSkipResponse {
    found: bool,
    #[serde(default)]
    results: Vec<AniSkipResult>,
}

#[derive(Debug, Deserialize)]
struct AniSkipResult {
    interval: AniSkipInterval,
    #[serde(rename = "skipType")]
    skip_type: String,
}

#[derive(Debug, Deserialize)]
struct AniSkipInterval {
    #[serde(rename = "startTime")]
    start_time: f64,
    #[serde(rename = "endTime")]
    end_time: f64,
}

pub fn parse_aniskip_response(json_str: &str) -> Vec<SkipInterval> {
    let Ok(resp) = serde_json::from_str::<AniSkipResponse>(json_str) else {
        return Vec::new();
    };
    if !resp.found {
        return Vec::new();
    }
    resp.results
        .into_iter()
        .filter(|r| r.interval.start_time >= 0.0 && r.interval.end_time > r.interval.start_time)
        .filter_map(|r| {
            let label = match r.skip_type.as_str() {
                "op" | "mixed-op" => "Skip Opening",
                "ed" | "mixed-ed" => "Skip Ending",
                "recap" => "Skip Recap",
                _ => return None,
            };
            Some(SkipInterval {
                label: label.to_string(),
                start_secs: r.interval.start_time,
                end_secs: r.interval.end_time,
            })
        })
        .collect()
}

pub fn active_skip_at(intervals: &[SkipInterval], pos_secs: f64) -> Option<&SkipInterval> {
    intervals
        .iter()
        .find(|i| pos_secs >= i.start_secs && pos_secs < (i.end_secs - 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_chapters_extending_beyond_media() {
        let chapters = vec![
            Chapter {
                title: "Opening".into(),
                start_secs: 5.0,
            },
            Chapter {
                title: "Main".into(),
                start_secs: 100.0,
            },
        ];
        assert!(detect_chapter_skips(&chapters, 60.0).is_empty());
        assert!(detect_chapter_skips(&chapters, f64::NAN).is_empty());
    }

    #[test]
    fn detects_english_and_japanese_skip_chapters() {
        let chapters = vec![
            Chapter {
                title: "Prologue".to_string(),
                start_secs: 0.0,
            },
            Chapter {
                title: "オープニング".to_string(),
                start_secs: 90.0,
            },
            Chapter {
                title: "Part A".to_string(),
                start_secs: 180.0,
            },
            Chapter {
                title: "ED".to_string(),
                start_secs: 1320.0,
            },
            Chapter {
                title: "Preview".to_string(),
                start_secs: 1410.0,
            },
        ];
        let skips = detect_chapter_skips(&chapters, 1440.0);
        assert_eq!(skips.len(), 3);
        assert_eq!(skips[0].label, "Skip Opening");
        assert_eq!(skips[1].label, "Skip Ending");
        assert_eq!(skips[2].label, "Skip Preview");
        assert_eq!(
            active_skip_at(&skips, 100.0).map(|s| s.label.as_str()),
            Some("Skip Opening")
        );
    }

    #[test]
    fn parses_aniskip_json() {
        let json = r#"{
            "found": true,
            "results": [
                { "interval": { "startTime": 85.2, "endTime": 175.0 }, "skipType": "op" },
                { "interval": { "startTime": 1300.0, "endTime": 1390.0 }, "skipType": "ed" }
            ]
        }"#;
        let skips = parse_aniskip_response(json);
        assert_eq!(skips.len(), 2);
        assert_eq!(skips[0].label, "Skip Opening");
        assert_eq!(skips[1].label, "Skip Ending");
    }

    #[test]
    fn parses_anime_title_and_episode_formats() {
        assert_eq!(
            parse_anime_title_and_episode("[SubsPlease] Show Name - 05 (1080p).mkv"),
            Some(("Show Name".to_string(), 5))
        );
        assert_eq!(
            parse_anime_title_and_episode("Show.Name.S01E12.1080p.mkv"),
            Some(("Show Name".to_string(), 12))
        );
        assert_eq!(
            parse_anime_title_and_episode("Show Name - 12v2 [1080p].mkv"),
            Some(("Show Name".to_string(), 12))
        );
        assert_eq!(
            parse_anime_title_and_episode("/media/anime/[Judas] Frieren - 28 [1080p].mkv"),
            Some(("Frieren".to_string(), 28))
        );
        assert_eq!(parse_anime_title_and_episode("random_movie.mkv"), None);
    }
}
