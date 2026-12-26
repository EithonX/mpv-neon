pub mod skipdb;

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

fn chapter_label(raw: &str) -> String {
    if raw.len() > 512 {
        return String::new();
    }
    let folded: String = raw
        .chars()
        .map(|c| match c {
            '！'..='～' => char::from_u32(u32::from(c) - 0xfee0).unwrap_or(c),
            _ => c,
        })
        .collect::<String>()
        .to_lowercase();
    let mut label = folded.trim().trim_start_matches(':').trim();
    if let Some(("en" | "eng" | "ja" | "jpn", tail)) = label.split_once(':') {
        label = tail.trim();
    }
    let marker = label.strip_prefix("chapter ").unwrap_or(label);
    if let Some((n, tail)) = marker.split_once([':', '.', '-'])
        && (1..=3).contains(&n.trim().len())
        && n.trim().bytes().all(|b| b.is_ascii_digit())
    {
        label = tail.trim();
    }
    label.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn post_credits_scene(chapters: &[Chapter], duration: f64) -> Option<f64> {
    let scene = chapters.iter().find(|c| {
        c.start_secs > duration * 0.66
            && c.start_secs < duration
            && matches!(
                chapter_label(&c.title).as_str(),
                "post-credits scene"
                    | "post-credit scene"
                    | "post credits scene"
                    | "after credits scene"
                    | "after-credits scene"
            )
    })?;
    Some(scene.start_secs)
}

pub fn valid_chapter_timeline(chapters: &[Chapter], duration: f64) -> bool {
    // mpv rebases container timestamps; codec preroll can shift edge chapters slightly outside playback.
    const EDGE_TOLERANCE: f64 = 0.25;
    duration.is_finite()
        && duration > 0.
        && chapters.iter().all(|c| {
            c.start_secs.is_finite()
                && c.start_secs >= -EDGE_TOLERANCE
                && c.start_secs <= duration + EDGE_TOLERANCE
        })
        && chapters
            .windows(2)
            .all(|p| p[0].start_secs <= p[1].start_secs)
}

pub fn detect_chapter_skips(chapters: &[Chapter], duration: f64) -> Vec<SkipInterval> {
    if !valid_chapter_timeline(chapters, duration) {
        return vec![];
    }
    let mut timeline: Vec<(f64, String)> = Vec::with_capacity(chapters.len());
    for chapter in chapters {
        let name = chapter_label(&chapter.title);
        let start = chapter.start_secs.clamp(0., duration);
        if let Some((time, old)) = timeline.last_mut()
            && *time == start
        {
            if *old != name {
                old.clear();
            }
        } else {
            timeline.push((start, name));
        }
    }
    timeline
        .windows(2)
        .filter_map(|pair| {
            let (start, end) = (pair[0].0, pair[1].0);
            let name = pair[0].1.as_str();
            let (label, min, max) = match name {
                "op" | "op1" | "op2" | "opening" | "opening theme" | "opening credits"
                | "オープニング"
                    if start < duration / 3. =>
                {
                    ("Skip Opening", 15., 150.)
                }
                "ed" | "ed1" | "ed2" | "ending" | "ending theme" | "end credits"
                | "エンディング"
                    if start > duration * 0.66 =>
                {
                    ("Skip Ending", 15., 150.)
                }
                "recap" | "previously on" | "前回のあらすじ" if start < duration / 3. => {
                    ("Skip Recap", 8., 180.)
                }
                n if n.starts_with("previously on ") && start == 0. => ("Skip Recap", 8., 180.),
                "preview" | "next episode preview" | "次回予告" if start > duration * 0.66 => {
                    ("Skip Preview", 5., 90.)
                }
                _ => return None,
            };
            (min..=max).contains(&(end - start)).then(|| SkipInterval {
                label: label.into(),
                start_secs: start,
                end_secs: end,
            })
        })
        .collect()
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

pub fn parse_jikan_candidates(json_str: &str) -> Result<Vec<MalCandidate>, &'static str> {
    const INVALID: &str = "Anime index returned invalid data";
    let parsed = serde_json::from_str::<serde_json::Value>(json_str).map_err(|_| INVALID)?;
    let data = parsed
        .get("data")
        .and_then(|d| d.as_array())
        .ok_or(INVALID)?;
    data.iter()
        .map(|item| {
            let mal_id = item
                .get("mal_id")
                .and_then(serde_json::Value::as_u64)
                .filter(|&id| id > 0)
                .ok_or(INVALID)?;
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
            titles.retain(|t| !t.trim().is_empty());
            (!titles.is_empty())
                .then_some(MalCandidate { mal_id, titles })
                .ok_or(INVALID)
        })
        .collect()
}

pub fn select_mal_candidate(
    query_title: &str,
    season: Option<u32>,
    candidates: &[MalCandidate],
) -> Option<u64> {
    let wanted = season.unwrap_or(1);
    let query = title_tokens(query_title);
    if query.is_empty() {
        return None;
    }
    let mut best = None;
    let mut tied = false;
    for candidate in candidates {
        let mut marker = None;
        let mut score = 0;
        let mut conflict = false;
        for title in &candidate.titles {
            let (base, found) = extract_season_marker(title);
            if let Some(n) = found {
                conflict |= n != wanted;
                marker = Some(n);
            }
            if title_tokens(&base) == query {
                score = 2;
            } else if let Some((main, _)) = base.split_once(':')
                && title_tokens(main) == query
            {
                score = score.max(1);
            }
        }
        if candidate.mal_id == 0 || conflict || (wanted > 1 && marker.is_none()) || score == 0 {
            continue;
        }
        match best {
            Some((rank, id)) if rank == score => tied |= id != candidate.mal_id,
            Some((rank, _)) if rank > score => (),
            _ => {
                best = Some((score, candidate.mal_id));
                tied = false;
            }
        }
    }
    best.filter(|_| !tied).map(|(_, id)| id)
}

fn title_tokens(title: &str) -> Vec<String> {
    title
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect()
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

pub fn parse_anime_episode(filename: &str) -> Option<AnimeEpisode> {
    let base = filename
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(filename)
        .trim();
    if base.is_empty()
        || base.len() > 512
        || base.contains(['?', '#', '=', '@', '%', '{', '}'])
        || base.chars().any(char::is_control)
        || crate::title::opaque(base)
    {
        return None;
    }

    let stem = match base.rsplit_once('.') {
        Some((left, ext))
            if matches!(
                ext.to_ascii_lowercase().as_str(),
                "mkv" | "mp4" | "avi" | "webm" | "m4v" | "ts" | "mov" | "ogm" | "m2ts"
            ) =>
        {
            left
        }
        _ => base,
    };

    let cleaned = strip_bracket_groups(stem);
    for (i, _) in cleaned.match_indices('.') {
        let mut prefix = cleaned[..i]
            .split([' ', '.', '_'])
            .rev()
            .filter(|part| !part.is_empty());
        let left = prefix.next()?.to_ascii_uppercase();
        let previous = prefix.next().unwrap_or_default();
        let right = cleaned[i + 1..].split([' ', '.', '_']).next()?;
        let numbered = previous == "-" || previous.eq_ignore_ascii_case("episode");
        let episode = (numbered && parse_episode_number(&left).is_some())
            || parse_season_episode_token(&left).is_some()
            || left
                .strip_prefix("EP")
                .or_else(|| left.strip_prefix('E'))
                .and_then(parse_episode_number)
                .is_some();
        if episode
            && ((right.bytes().all(|b| b.is_ascii_digit()) && !right.is_empty())
                || parse_episode_number(right).is_some())
        {
            return None;
        }
    }
    let normalized = cleaned.replace(['.', '_'], " ");
    let collapsed = collapse_spaces(&normalized);
    if collapsed.is_empty() {
        return None;
    }

    let tokens: Vec<&str> = collapsed.split_whitespace().collect();
    let mut parsed_title = String::new();
    let mut result = None;
    let mut season = None;
    for (i, tok) in tokens.iter().enumerate() {
        let up = tok.to_ascii_uppercase();
        if matches!(
            up.as_str(),
            "OVA" | "OAD" | "SP" | "SPECIAL" | "SPECIALS" | "NCOP" | "NCED" | "PART" | "&" | "+"
        ) {
            return None;
        }
        let explicit = parse_season_episode_token(tok);
        let previous = i.checked_sub(1).map_or("", |n| tokens[n]);
        let numbered = previous == "-" || previous.eq_ignore_ascii_case("episode");
        let ep = explicit
            .map(|(_, ep)| ep)
            .or_else(|| {
                up.strip_prefix("EP")
                    .or_else(|| up.strip_prefix('E'))
                    .and_then(parse_episode_number)
            })
            .or_else(|| numbered.then(|| parse_episode_number(tok)).flatten());
        if let Some(ep) = ep {
            if let Some(old) = result {
                if old != ep {
                    return None;
                }
            } else {
                let end = if numbered { i - 1 } else { i };
                let title = clean_title_tokens(&tokens[..end]);
                let (title, hint) = extract_season_marker(&title);
                if title.is_empty() || hint.zip(explicit).is_some_and(|(n, (m, _))| n != m) {
                    return None;
                }
                season = explicit.map(|(n, _)| n).or(hint);
                result = Some(ep);
                parsed_title = title;
            }
            if explicit.is_some_and(|(n, _)| Some(n) != season) {
                return None;
            }
        }
    }
    Some(AnimeEpisode {
        title: parsed_title,
        season,
        episode: result?,
    })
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
    if let Some((s, e)) = up.split_once('X')
        && (1..=2).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_digit())
    {
        let n = s.parse().ok()?;
        return (1..=20)
            .contains(&n)
            .then_some((n, parse_episode_number(e)?));
    }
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
    results: Vec<AniSkipResult>,
}

#[derive(Debug, Deserialize)]
struct AniSkipResult {
    interval: AniSkipInterval,
    #[serde(rename = "skipType")]
    skip_type: String,
    #[serde(rename = "episodeLength", default)]
    episode_length: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct AniSkipInterval {
    #[serde(rename = "startTime")]
    start_time: f64,
    #[serde(rename = "endTime")]
    end_time: f64,
}

pub fn parse_aniskip_response(json_str: &str) -> Result<Vec<SkipInterval>, &'static str> {
    aniskip_for_duration(json_str, None, None)
}

pub fn aniskip_for_duration(
    json_str: &str,
    duration: Option<f64>,
    expected_found: Option<bool>,
) -> Result<Vec<SkipInterval>, &'static str> {
    const INVALID: &str = "AniSkip returned invalid data";
    let resp = serde_json::from_str::<AniSkipResponse>(json_str).map_err(|_| INVALID)?;
    if resp.found == resp.results.is_empty()
        || expected_found.is_some_and(|expected| expected != resp.found)
    {
        return Err(INVALID);
    }
    if !resp.found {
        return Ok(Vec::new());
    }
    let mut results: Vec<_> = resp
        .results
        .into_iter()
        .filter(|r| {
            duration.is_none_or(|d| {
                d.is_finite()
                    && d > 0.
                    && r.interval.end_time <= d
                    && r.episode_length.is_none_or(|reported| {
                        reported > 0. && (reported - d).abs() <= 2_f64.max(0.005 * d)
                    })
            })
        })
        .filter(|r| {
            r.interval.start_time.is_finite()
                && r.interval.end_time.is_finite()
                && r.interval.start_time >= 0.0
                && r.interval.end_time > r.interval.start_time
        })
        .filter_map(|r| {
            let label = match r.skip_type.as_str() {
                "op" => "Skip Opening",
                "ed" => "Skip Ending",
                "recap" => "Skip Recap",
                _ => return None,
            };
            Some(SkipInterval {
                label: label.to_string(),
                start_secs: r.interval.start_time,
                end_secs: r.interval.end_time,
            })
        })
        .collect();
    let mut conflicts = std::collections::HashSet::new();
    let mut seen = std::collections::HashMap::new();
    results.retain(|x| {
        if let Some(old) = seen.insert(x.label.clone(), (x.start_secs, x.end_secs)) {
            if old != (x.start_secs, x.end_secs) {
                conflicts.insert(x.label.clone());
            }
            false
        } else {
            true
        }
    });
    results.retain(|x| !conflicts.contains(&x.label));
    Ok(results)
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
    fn broken_lookup_payloads_are_not_legitimate_empty_results() {
        assert!(parse_jikan_candidates("not JSON").is_err());
        assert!(parse_jikan_candidates(r#"{"status":429,"message":"Rate limited"}"#).is_err());
        assert!(parse_jikan_candidates(r#"{"data":[{"title":"missing identifier"}]}"#).is_err());
        assert!(parse_jikan_candidates(r#"{"data":[]}"#).unwrap().is_empty());
        assert!(parse_aniskip_response("not JSON").is_err());
        assert!(parse_aniskip_response(r#"{"found":true,"results":[]}"#).is_err());
        let missing = r#"{"found":false,"results":[]}"#;
        assert!(
            aniskip_for_duration(missing, Some(1200.), Some(false))
                .unwrap()
                .is_empty()
        );
        assert!(aniskip_for_duration(missing, Some(1200.), Some(true)).is_err());
    }

    #[test]
    fn chapter_prefixes_and_duplicate_boundaries() {
        let chapters = |name: &str| {
            [
                (0., "en:Intro"),
                (60., "en:Chapter 02: ＯＰ"),
                (60., name),
                (150., "Part A"),
                (1200., "ja:エンディング"),
                (1290., "en:Post-credits scene"),
            ]
            .map(|(start_secs, title)| Chapter {
                start_secs,
                title: title.into(),
            })
        };
        let valid = chapters(":OP");
        let skips = detect_chapter_skips(&valid, 1320.);
        assert_eq!(skips.len(), 2);
        assert_eq!(skips[0].start_secs, 60.);
        assert_eq!(skips[1].end_secs, 1290.);
        assert_eq!(post_credits_scene(&valid, 1320.), Some(1290.));
        let mut conflict = chapters("Part B");
        conflict[5].title = "Epilogue".into();
        assert_eq!(detect_chapter_skips(&conflict, 1320.).len(), 1);
        assert_eq!(post_credits_scene(&conflict, 1320.), None);
    }

    #[test]
    fn community_conflicts_and_cut_mismatch_are_per_role() {
        let body = r#"{"found":true,"results":[
        {"skipType":"op","interval":{"startTime":10,"endTime":100},"episodeLength":1410},
        {"skipType":"op","interval":{"startTime":11,"endTime":101},"episodeLength":1410},
        {"skipType":"ed","interval":{"startTime":1300,"endTime":1390},"episodeLength":1410}
        ]}"#;
        assert_eq!(
            aniskip_for_duration(body, Some(1411.), Some(true))
                .unwrap()
                .len(),
            1
        );
        assert!(
            aniskip_for_duration(body, Some(1450.), Some(true))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn small_mux_preroll_is_normalized_without_accepting_invalid_timestamps() {
        let mut chapters = vec![
            Chapter {
                title: "Opening".into(),
                start_secs: -0.023,
            },
            Chapter {
                title: "Story".into(),
                start_secs: 19.977,
            },
        ];
        let skips = detect_chapter_skips(&chapters, 40.);
        assert_eq!(
            skips,
            [SkipInterval {
                label: "Skip Opening".into(),
                start_secs: 0.,
                end_secs: 19.977
            }]
        );
        chapters[0].start_secs = -1.;
        assert!(detect_chapter_skips(&chapters, 40.).is_empty());
    }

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
        assert_eq!(skips.len(), 2);
        assert_eq!(skips[0].label, "Skip Opening");
        assert_eq!(skips[1].label, "Skip Ending");
        assert!(active_skip_at(&skips, 1420.).is_none());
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
        let skips = parse_aniskip_response(json).unwrap();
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
    fn ambiguous_or_partial_matches_are_not_automatic() {
        for name in [
            "Show - 17.5.mkv",
            "Show.EP17.5.mkv",
            "Show - 17.00.mkv",
            "Show - 17.5",
            "Show.S01E12.5.mkv",
            "Show.S01E02.E03.mkv",
            "Show - 02 - 03.mkv",
            "Show Season 3 S02E01.mkv",
            "Show OVA - 01.mkv",
            "Show - 01 & 02.mkv",
        ] {
            assert_eq!(parse_anime_episode(name), None, "{name}");
        }
        for (name, expected) in [
            ("Show.2x03.mkv", 3),
            ("Show.S02E01.BluRay.Dual-Audio.Opus.2.0.x265.mkv", 1),
            ("Show.S01E05.EPISODE.05.mkv", 5),
            ("[Group] Show - 0010 - Story.mkv", 10),
        ] {
            assert_eq!(
                parse_anime_episode(name).map(|p| (p.title, p.episode)),
                Some(("Show".into(), expected))
            );
        }
        let mut rows = vec![MalCandidate {
            mal_id: 1,
            titles: vec!["青い春".into(), "Blue Spring".into()],
        }];
        assert_eq!(select_mal_candidate("Blue", None, &rows), None);
        assert_eq!(select_mal_candidate("青い春", None, &rows), Some(1));
        rows.push(MalCandidate {
            mal_id: 2,
            titles: vec!["Blue Spring".into()],
        });
        assert_eq!(select_mal_candidate("Blue Spring", None, &rows), None);
    }

    #[test]
    fn jikan_selection_requires_title_match_and_season_entry() {
        let candidates = parse_jikan_candidates(
            r#"{"data":[
                {"mal_id":1,"title":"Totally Different Show","title_english":"Totally Different"},
                {"mal_id":2,"title":"Show Name","title_english":"Show Name"},
                {"mal_id":3,"title":"Show Name 2nd Season","title_english":"Show Name Season 2"}
            ]}"#,
        )
        .unwrap();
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
