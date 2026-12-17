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
            .map_or(duration_secs, |next| next.start_secs);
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnimeEpisode {
    pub title: String,
    pub season: Option<u32>,
    pub episode: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MalCandidate {
    pub mal_id: u64,
    pub titles: Vec<String>,
}

/// Parses anime release filenames into `(show_title, episode_number)`.
/// Handles fansub formats (`[Group] Show Name - 05 (1080p).mkv`, `Show Name - 12v2 [1080p].mkv`)
/// and scene formats (`Show.Name.S01E12.1080p.mkv`).
pub fn parse_anime_episode(filename: &str) -> Option<AnimeEpisode> {
    let (title, episode) = parse_anime_title_and_episode_inner(filename)?;
    let (title, season, episode) = match episode {
        EpisodeParse::SeasonEpisode(season, ep) => (title, Some(season), ep),
        EpisodeParse::Episode(ep) => {
            let (clean, season) = extract_season_marker(&title);
            (clean, season, ep)
        }
    };
    if title.is_empty() {
        return None;
    }
    Some(AnimeEpisode {
        title,
        season,
        episode,
    })
}

pub fn parse_jikan_candidates(json_str: &str) -> Vec<MalCandidate> {
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(json_str) else {
        return Vec::new();
    };
    let Some(data) = parsed.get("data").and_then(|d| d.as_array()) else {
        return Vec::new();
    };
    data.iter()
        .filter_map(|item| {
            let mal_id = item.get("mal_id").and_then(serde_json::Value::as_u64)?;
            let mut titles = Vec::new();
            for key in ["title", "title_english", "title_japanese"] {
                if let Some(t) = item.get(key).and_then(|v| v.as_str()) {
                    titles.push(t.to_string());
                }
            }
            if let Some(synonyms) = item.get("title_synonyms").and_then(|v| v.as_array()) {
                titles.extend(
                    synonyms
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_string)),
                );
            }
            if let Some(all) = item.get("titles").and_then(|v| v.as_array()) {
                titles.extend(
                    all.iter().filter_map(|v| {
                        v.get("title").and_then(|t| t.as_str()).map(str::to_string)
                    }),
                );
            }
            (!titles.is_empty()).then_some(MalCandidate { mal_id, titles })
        })
        .collect()
}

pub fn select_mal_candidate(
    query_title: &str,
    season: Option<u32>,
    candidates: &[MalCandidate],
) -> Option<u64> {
    let wanted = season.unwrap_or(1);
    let mut best: Option<(f64, u64)> = None;
    for candidate in candidates {
        let mut score = 0.0f64;
        let mut marker: Option<u32> = None;
        for title in &candidate.titles {
            let (base, found) = extract_season_marker(title);
            if found.is_some() {
                marker = found;
            }
            score = score.max(title_similarity(query_title, &base));
        }
        if marker.is_some_and(|m| m != wanted) {
            continue;
        }
        if wanted > 1 && marker != Some(wanted) {
            continue;
        }
        if score >= 0.6 && best.is_none_or(|(b, _)| score > b) {
            best = Some((score, candidate.mal_id));
        }
    }
    best.map(|(_, id)| id)
}

fn title_tokens(title: &str) -> Vec<String> {
    title
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

fn title_similarity(a: &str, b: &str) -> f64 {
    let a = title_tokens(a);
    let b = title_tokens(b);
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    let shared = a.iter().filter(|t| b.contains(t)).count() as f64;
    let dice = 2.0 * shared / (a.len() + b.len()) as f64;
    let containment = shared / a.len().min(b.len()) as f64;
    dice.max(containment * 0.85)
}

fn ordinal_number(token: &str) -> Option<u32> {
    let digits: String = token.chars().take_while(char::is_ascii_digit).collect();
    let suffix = &token[digits.len()..];
    if digits.is_empty() || !matches!(suffix, "st" | "nd" | "rd" | "th") {
        return None;
    }
    digits.parse().ok().filter(|n| (1..=20).contains(n))
}

fn roman_number(token: &str) -> Option<u32> {
    match token.to_ascii_uppercase().as_str() {
        "II" => Some(2),
        "III" => Some(3),
        "IV" => Some(4),
        "V" => Some(5),
        "VI" => Some(6),
        _ => None,
    }
}

pub(crate) fn extract_season_marker(title: &str) -> (String, Option<u32>) {
    let tokens: Vec<&str> = title.split_whitespace().collect();
    let clean = |keep: usize| {
        tokens[..keep]
            .join(" ")
            .trim_matches(|c: char| c == '-' || c == ':' || c.is_whitespace())
            .to_string()
    };
    if tokens.len() >= 3 {
        let last = tokens[tokens.len() - 1].trim_matches(|c: char| !c.is_ascii_alphanumeric());
        let prev = tokens[tokens.len() - 2].trim_matches(|c: char| !c.is_ascii_alphanumeric());
        if prev.eq_ignore_ascii_case("season")
            && let Ok(n) = last.parse::<u32>()
            && (1..=20).contains(&n)
        {
            return (clean(tokens.len() - 2), Some(n));
        }
        if last.eq_ignore_ascii_case("season")
            && let Some(n) = ordinal_number(&prev.to_ascii_lowercase())
        {
            return (clean(tokens.len() - 2), Some(n));
        }
    }
    if tokens.len() >= 2 {
        let last = tokens[tokens.len() - 1].trim_matches(|c: char| !c.is_ascii_alphanumeric());
        if let Some(rest) = last.strip_prefix('S').or_else(|| last.strip_prefix('s'))
            && let Ok(n) = rest.parse::<u32>()
            && (1..=20).contains(&n)
        {
            return (clean(tokens.len() - 1), Some(n));
        }
        if let Some(n) = roman_number(last) {
            return (clean(tokens.len() - 1), Some(n));
        }
    }
    (title.trim().to_string(), None)
}

enum EpisodeParse {
    Episode(u32),
    SeasonEpisode(u32, u32),
}

fn parse_anime_title_and_episode_inner(filename: &str) -> Option<(String, EpisodeParse)> {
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
        if let Some((season, ep)) = parse_season_episode_token(tok) {
            let title = clean_title_tokens(&tokens[..i]);
            if !title.is_empty() {
                return Some((title, EpisodeParse::SeasonEpisode(season, ep)));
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
                return Some((title, EpisodeParse::Episode(ep)));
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
                return Some((title, EpisodeParse::Episode(ep)));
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

fn parse_season_episode_token(tok: &str) -> Option<(u32, u32)> {
    let up = tok.to_ascii_uppercase();
    let rest = up.strip_prefix('S')?;
    let e_pos = rest.find('E')?;
    let season_part = &rest[..e_pos];
    let ep_part = &rest[e_pos + 1..];
    if season_part.is_empty() || !season_part.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let season = season_part.parse::<u32>().ok()?;
    if !(1..=20).contains(&season) {
        return None;
    }
    parse_episode_number(ep_part).map(|ep| (season, ep))
}

fn parse_episode_number(tok: &str) -> Option<u32> {
    let trimmed = tok.trim();
    if trimmed.is_empty() {
        return None;
    }
    let digits: String = trimmed.chars().take_while(char::is_ascii_digit).collect();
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
        .filter(|r| {
            r.interval.start_time.is_finite()
                && r.interval.end_time.is_finite()
                && r.interval.start_time >= 0.0
                && r.interval.end_time > r.interval.start_time
        })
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
    fn season_episode_never_collapses_to_season_one() {
        assert_eq!(
            parse_anime_episode("Show.Name.S02E05.1080p.mkv"),
            Some(AnimeEpisode {
                title: "Show Name".to_string(),
                season: Some(2),
                episode: 5,
            })
        );
        assert_eq!(
            parse_anime_episode("[Group] Show Name Season 2 - 05 [1080p].mkv")
                .map(|p| (p.title, p.season, p.episode)),
            Some(("Show Name".to_string(), Some(2), 5))
        );
        assert_eq!(
            parse_anime_episode("[Group] Show Name 2nd Season - 05 [1080p].mkv")
                .map(|p| (p.title, p.season, p.episode)),
            Some(("Show Name".to_string(), Some(2), 5))
        );
        assert_eq!(
            parse_anime_episode("[Group] Show Name - 05 [1080p].mkv")
                .map(|p| (p.title, p.season, p.episode)),
            Some(("Show Name".to_string(), None, 5))
        );
    }

    #[test]
    fn jikan_selection_requires_title_match_and_season_entry() {
        let candidates = parse_jikan_candidates(
            r#"{"data":[
                {"mal_id":1,"title":"Totally Different Show","title_english":"Totally Different"},
                {"mal_id":2,"title":"Show Name","title_english":"Show Name"},
                {"mal_id":3,"title":"Show Name 2nd Season","title_english":"Show Name Season 2"}
            ]}"#,
        );
        assert_eq!(candidates.len(), 3);
        assert_eq!(
            select_mal_candidate("Show Name", None, &candidates),
            Some(2)
        );
        assert_eq!(
            select_mal_candidate("Show Name", Some(1), &candidates),
            Some(2)
        );
        assert_eq!(
            select_mal_candidate("Show Name", Some(2), &candidates),
            Some(3)
        );
        assert_eq!(
            select_mal_candidate("Show Name", Some(3), &candidates),
            None
        );
        assert_eq!(
            select_mal_candidate("Unrelated Title", None, &candidates),
            None
        );
        let frieren = vec![MalCandidate {
            mal_id: 52991,
            titles: vec![
                "Sousou no Frieren".to_string(),
                "Frieren: Beyond Journey's End".to_string(),
            ],
        }];
        assert_eq!(select_mal_candidate("Frieren", None, &frieren), Some(52991));
    }

    #[test]
    fn parses_anime_title_and_episode_formats() {
        assert_eq!(
            parse_anime_episode("[SubsPlease] Show Name - 05 (1080p).mkv")
                .map(|p| (p.title, p.episode)),
            Some(("Show Name".to_string(), 5))
        );
        assert_eq!(
            parse_anime_episode("Show.Name.S01E12.1080p.mkv").map(|p| (p.title, p.episode)),
            Some(("Show Name".to_string(), 12))
        );
        assert_eq!(
            parse_anime_episode("Show Name - 12v2 [1080p].mkv").map(|p| (p.title, p.episode)),
            Some(("Show Name".to_string(), 12))
        );
        assert_eq!(
            parse_anime_episode("/media/anime/[Judas] Frieren - 28 [1080p].mkv")
                .map(|p| (p.title, p.episode)),
            Some(("Frieren".to_string(), 28))
        );
        assert_eq!(
            parse_anime_episode("random_movie.mkv").map(|p| (p.title, p.episode)),
            None
        );
    }

    #[test]
    fn mutated_anime_filenames_never_panic() {
        let seeds = [
            "[SubsPlease] Frieren - 05 (1080p) [ABCD1234].mkv",
            "Show.Name.S02E12.2160p.WEB-DL.mkv",
            "Another Show - 12v2 [720p].mp4",
        ];
        let alphabet: Vec<char> = "abcXYZ0123456789 -._[]()SEv\x00é字/\\".chars().collect();
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as usize
        };
        for seed in seeds {
            for _ in 0..600 {
                let mut chars: Vec<char> = seed.chars().collect();
                for _ in 0..1 + next() % 8 {
                    let at = next() % chars.len();
                    chars[at] = alphabet[next() % alphabet.len()];
                }
                let mutated: String = chars.into_iter().collect();
                if let Some(parsed) = parse_anime_episode(&mutated) {
                    assert!(!parsed.title.is_empty());
                }
            }
        }
        for ep in [1u32, 9, 10, 99, 100, 1234] {
            let name = format!("[Group] Round Trip Show - {ep:02} (1080p).mkv");
            let parsed = parse_anime_episode(&name).expect("generated name parses");
            assert_eq!(parsed.title, "Round Trip Show");
            assert_eq!(parsed.episode, ep);
        }
    }
}
