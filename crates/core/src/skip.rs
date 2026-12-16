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
        if (15.0..=210.0).contains(&span) {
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
        .filter(|r| r.interval.end_time > r.interval.start_time)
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
}
