use serde::{Deserialize, Serialize};

use crate::nonneg_u64;

#[derive(Debug, Clone, PartialEq)]
pub struct SubtitleCue {
    pub start_secs: f64,
    pub end_secs: f64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchMatch {
    pub start_sec: f64,
    pub timestamp_str: String,
    pub snippet: String,
}

pub(crate) fn format_timestamp(secs: f64) -> String {
    let total = nonneg_u64(secs.floor());
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

pub(crate) fn strip_ass_and_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    let mut in_brace = false;
    let mut in_angle = false;

    while let Some(c) = chars.next() {
        match c {
            '{' => in_brace = true,
            '}' if in_brace => in_brace = false,
            '<' if !in_brace => in_angle = true,
            '>' if in_angle => in_angle = false,
            '\\' if !in_brace && !in_angle => {
                if let Some(&next) = chars.peek() {
                    if matches!(next, 'N' | 'n' | 'h') {
                        chars.next();
                        out.push(' ');
                    } else {
                        out.push(c);
                    }
                }
            }
            _ if !in_brace && !in_angle => out.push(c),
            _ => {}
        }
    }

    collapse_ws(&out)
}

fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = true;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

pub fn parse_subtitles(content: &str) -> Vec<SubtitleCue> {
    let trimmed = content.trim_start_matches('\u{feff}').trim_start();
    if trimmed.contains("[Events]") || trimmed.starts_with("[Script Info]") {
        parse_ass(trimmed)
    } else {
        parse_srt_or_vtt(trimmed)
    }
}

pub(crate) fn parse_ass(content: &str) -> Vec<SubtitleCue> {
    let mut cues = Vec::new();
    let mut in_events = false;
    let mut start_idx: Option<usize> = None;
    let mut end_idx: Option<usize> = None;
    let mut text_idx: Option<usize> = None;
    let mut total_cols: usize = 0;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_events = line.eq_ignore_ascii_case("[Events]");
            continue;
        }
        if !in_events {
            continue;
        }
        if let Some(rest) = line.strip_prefix("Format:") {
            let cols: Vec<String> = rest
                .split(',')
                .map(|c| c.trim().to_ascii_lowercase())
                .collect();
            total_cols = cols.len();
            start_idx = cols.iter().position(|c| c == "start");
            end_idx = cols.iter().position(|c| c == "end");
            text_idx = cols.iter().position(|c| c == "text");
            continue;
        }
        if let Some(rest) = line.strip_prefix("Dialogue:") {
            let (Some(si), Some(ei), Some(ti)) = (start_idx, end_idx, text_idx) else {
                continue;
            };
            if total_cols > 64 {
                continue;
            }
            let mut parts: Vec<&str> = rest.splitn(ti + 1, ',').collect();
            let Some(tail) = parts.pop() else {
                continue;
            };
            let mut suffix: Vec<_> = tail.rsplitn(total_cols - ti, ',').collect();
            suffix.reverse();
            parts.extend(suffix);
            if parts.len() < total_cols {
                continue;
            }
            let Some(start) = parse_ass_time(parts[si].trim()) else {
                continue;
            };
            let Some(end) = parse_ass_time(parts[ei].trim()).filter(|&end| end > start) else {
                continue;
            };
            let text = strip_ass_and_html_tags(parts[ti]);
            if !text.is_empty() {
                cues.push(SubtitleCue {
                    start_secs: start,
                    end_secs: end,
                    text,
                });
            }
        }
    }
    cues
}

pub(crate) fn parse_srt_or_vtt(content: &str) -> Vec<SubtitleCue> {
    let mut cues = Vec::new();
    let normalized = content.replace("\r\n", "\n");
    for block in normalized.split("\n\n") {
        let mut lines = block.lines().map(str::trim).filter(|l| !l.is_empty());
        let Some(first) = lines.next() else {
            continue;
        };
        let timing_line = if first.contains("-->") {
            first
        } else {
            match lines.next() {
                Some(l) if l.contains("-->") => l,
                _ => continue,
            }
        };
        let Some((lhs, rhs)) = timing_line.split_once("-->") else {
            continue;
        };
        let Some(start) = parse_srt_vtt_time(lhs.trim()) else {
            continue;
        };
        let rhs_time = rhs.split_whitespace().next().unwrap_or("");
        let Some(end) = parse_srt_vtt_time(rhs_time).filter(|&end| end > start) else {
            continue;
        };
        let joined: String = lines.collect::<Vec<_>>().join(" ");
        let text = strip_ass_and_html_tags(&joined);
        if !text.is_empty() {
            cues.push(SubtitleCue {
                start_secs: start,
                end_secs: end,
                text,
            });
        }
    }
    cues
}

fn parse_ass_time(s: &str) -> Option<f64> {
    let mut parts = s.split(':');
    let h: f64 = parts.next()?.parse().ok()?;
    let m: f64 = parts.next()?.parse().ok()?;
    let sec: f64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    checked_timestamp(h, m, sec)
}

fn checked_timestamp(h: f64, m: f64, sec: f64) -> Option<f64> {
    if !h.is_finite() || h < 0.0 || !(0.0..60.0).contains(&m) || !(0.0..60.0).contains(&sec) {
        return None;
    }
    let value = h * 3600.0 + m * 60.0 + sec;
    value.is_finite().then_some(value)
}

fn parse_srt_vtt_time(s: &str) -> Option<f64> {
    let clean = s.replace(',', ".");
    let parts: Vec<&str> = clean.split(':').collect();
    match parts.len() {
        3 => {
            let h: f64 = parts[0].parse().ok()?;
            let m: f64 = parts[1].parse().ok()?;
            let sec: f64 = parts[2].parse().ok()?;
            checked_timestamp(h, m, sec)
        }
        2 => {
            let m: f64 = parts[0].parse().ok()?;
            let sec: f64 = parts[1].parse().ok()?;
            checked_timestamp(0.0, m, sec)
        }
        _ => None,
    }
}

pub fn search_cues(cues: &[SubtitleCue], query: &str, limit: usize) -> Vec<SearchMatch> {
    let q = query.trim().to_lowercase();
    if q.is_empty() || limit == 0 {
        return Vec::new();
    }
    let tokens: Vec<&str> = q.split_whitespace().collect();
    let mut exact = Vec::new();
    let mut token_hits = Vec::new();

    for cue in cues {
        let low = cue.text.to_lowercase();
        if low.contains(&q) {
            exact.push(cue);
            if exact.len() == limit {
                break;
            }
        } else if token_hits.len() < limit
            && tokens.len() > 1
            && tokens.iter().all(|tok| low.contains(tok))
        {
            token_hits.push(cue);
        }
    }

    exact
        .into_iter()
        .chain(token_hits)
        .take(limit)
        .map(|c| SearchMatch {
            start_sec: c.start_secs,
            timestamp_str: format_timestamp(c.start_secs),
            snippet: c.text.chars().take(320).collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ass_text_between_timestamps_preserves_commas() {
        let cues =
            parse_ass("[Events]\nFormat: Start, Text, End\nDialogue: 0:00:01,Été, 世界,0:00:02");
        assert_eq!(search_cues(&cues, "été", 1)[0].snippet, "Été, 世界");
    }

    #[test]
    fn parses_ass_with_custom_format_order_and_strips_tags() {
        let ass = "\
[Script Info]
Title: Test

[Events]
Format: Layer, Start, End, Style, Text
Dialogue: 0,0:01:12.50,0:01:15.00,Default,{\\i1\\pos(320,240)}Hello\\N{\\b1}World!
Dialogue: 0,0:02:00.00,0:02:03.00,Default,Find the hidden key quickly.
";
        let cues = parse_subtitles(ass);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].text, "Hello World!");
        assert!((cues[0].start_secs - 72.5).abs() < 0.01);

        let hits = search_cues(&cues, "hidden key", 12);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].timestamp_str, "02:00");
    }

    #[test]
    fn parses_srt_and_vtt_and_ranks_exact_phrase_first() {
        let vtt = "\
WEBVTT

00:10.000 --> 00:12.000
The <i>red</i> door and the blue key.

00:20.000 --> 00:22.000
Open the blue key box now.
";
        let cues = parse_subtitles(vtt);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].text, "The red door and the blue key.");

        let hits = search_cues(&cues, "blue key", 12);
        assert_eq!(hits.len(), 2);

        let ranked = search_cues(&cues, "red key", 12);
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].timestamp_str, "00:10");
    }

    #[test]
    fn rejects_nonfinite_negative_and_reverse_timestamps() {
        let invalid = [
            "1\n00:00:NaN --> 00:00:04,000\nhello",
            "1\n00:00:-1 --> 00:00:04,000\nhello",
            "1\n00:00:05,000 --> 00:00:02,000\nhello",
            "1\n00:00:01,000 --> nonsense\nhello",
        ];
        for s in invalid {
            assert!(parse_subtitles(s).is_empty(), "{s}");
        }
    }

    #[test]
    fn mutated_subtitle_corpus_never_panics_and_cues_stay_ordered() {
        let seeds = [
            "[Script Info]\n[Events]\nFormat: Layer, Start, End, Style, Text\nDialogue: 0,0:00:01.00,0:00:03.50,Default,{\\pos(1,2)}Hello, world\nDialogue: 0,0:01:00.00,0:01:02.00,Default,Second line\n",
            "1\n00:00:01,000 --> 00:00:03,500\nHello <i>world</i>\n\n2\n00:01:00,000 --> 00:01:02,000\nSecond\n",
            "WEBVTT\n\n00:01.000 --> 00:03.500\nHello\n\n01:00.000 --> 01:02.000\nSecond\n",
        ];
        let alphabet: Vec<char> = "0123456789:,.->[]{}DialogueFormatStartEndText \n\t\x00é字"
            .chars()
            .collect();
        let mut state = 0x2545_f491_4f6c_dd1du64;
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
                for cue in parse_subtitles(&mutated) {
                    assert!(cue.start_secs.is_finite() && cue.end_secs.is_finite());
                    assert!(cue.start_secs >= 0.0 && cue.end_secs > cue.start_secs);
                    assert!(!cue.text.is_empty());
                }
            }
        }
    }
}
