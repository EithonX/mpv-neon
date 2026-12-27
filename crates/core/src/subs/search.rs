use serde::{Deserialize, Serialize};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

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
    #[serde(default)]
    pub match_start_byte: usize,
    #[serde(default)]
    pub match_end_byte: usize,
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
    let mut lines = trimmed.lines().map(str::trim).peekable();
    while let Some(line) = lines.next() {
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        if line == "WEBVTT"
            || line
                .strip_prefix("WEBVTT")
                .is_some_and(|s| s.starts_with([' ', '\t']))
            || parse_srt_vtt_timing(line).is_some()
        {
            break;
        }
        if line.eq_ignore_ascii_case("[events]") || line.eq_ignore_ascii_case("[script info]") {
            if lines
                .peek()
                .is_some_and(|next| parse_srt_vtt_timing(next).is_some())
            {
                break;
            }
            return parse_ass(trimmed);
        }
    }
    parse_srt_or_vtt(trimmed)
}

const DOWNLOAD_BYTES: usize = 2 * 1024 * 1024;
const DOWNLOAD_CUE_BYTES: usize = 16 * 1024;
const DOWNLOAD_CUES: usize = 20_000;
const DOWNLOAD_ACTIVE_CUES: usize = 32;
const DOWNLOAD_ACTIVE_BYTES: usize = 64 * 1024;
const INVALID_SRT: &str = "Invalid SRT download";
const SRT_LIMIT: &str = "SRT download exceeds caption limits";

fn download_timestamp(value: &str) -> Option<u64> {
    let (hours, rest) = value.split_once(':')?;
    let (minutes, rest) = rest.split_once(':')?;
    let (seconds, millis) = rest.split_once([',', '.'])?;
    if !(1..=3).contains(&hours.len())
        || minutes.len() != 2
        || seconds.len() != 2
        || millis.len() != 3
        || ![hours, minutes, seconds, millis]
            .iter()
            .all(|s| s.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let hours: u64 = hours.parse().ok()?;
    let minutes: u64 = minutes.parse().ok()?;
    let seconds: u64 = seconds.parse().ok()?;
    let millis: u64 = millis.parse().ok()?;
    (minutes < 60 && seconds < 60)
        .then_some(((hours * 60 + minutes) * 60 + seconds) * 1000 + millis)
}

fn download_timing(line: &str) -> Option<(u64, u64)> {
    let (start, rest) = line.split_once("-->")?;
    let start = download_timestamp(start.trim())?;
    let mut rest = rest.split_whitespace();
    let end = download_timestamp(rest.next()?)?;
    for position in rest {
        let (key, value) = position.split_once(':')?;
        if !matches!(key, "X1" | "X2" | "Y1" | "Y2") || value.parse::<i32>().is_err() {
            return None;
        }
    }
    (end > start).then_some((start, end))
}

fn hidden_download_timing(line: &str) -> bool {
    // FFmpeg's SRT reader splits lines beyond its 4095-byte payload buffer.
    // Preserve the conservative guard for those lines, including later arrows.
    if line.len() > 4095 {
        return line
            .rsplit_once("-->")
            .is_some_and(|(prefix, _)| prefix.contains(':'));
    }
    let Some((prefix, _)) = line.trim_start().split_once("-->") else {
        return false;
    };
    let prefix = prefix.strip_prefix(['+', '-']).unwrap_or(prefix);
    let digits = prefix.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && prefix.as_bytes().get(digits) == Some(&b':')
}

/// Validates complete online SRT payloads before handing them to the renderer.
/// These limits do not restrict user-provided local subtitles or dialogue search.
pub fn validate_downloaded_srt(data: &str) -> Result<(), &'static str> {
    let data = data.trim_start_matches('\u{feff}').trim();
    if data.len() > DOWNLOAD_BYTES || data.lines().any(|line| line.len() > DOWNLOAD_CUE_BYTES) {
        return Err(SRT_LIMIT);
    }
    if data
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        || data
            .as_bytes()
            .iter()
            .enumerate()
            .any(|(idx, b)| *b == b'\r' && data.as_bytes().get(idx + 1) != Some(&b'\n'))
    {
        return Err(INVALID_SRT);
    }
    let mut lines = data.lines().peekable();
    let mut events = Vec::new();
    let mut visible = false;
    while let Some(line) = lines.next() {
        if line.trim().is_empty() {
            continue;
        }
        if events.len() / 2 == DOWNLOAD_CUES {
            return Err(SRT_LIMIT);
        }
        if line.trim().parse::<u32>().is_err() {
            return Err(INVALID_SRT);
        }
        let (start, end) = lines.next().and_then(download_timing).ok_or(INVALID_SRT)?;
        let mut caption_bytes = 0;
        while lines.peek().is_some_and(|line| !line.trim().is_empty()) {
            let line = lines.next().ok_or(INVALID_SRT)?;
            let text = line.trim();
            if text.eq_ignore_ascii_case("[events]")
                || text.eq_ignore_ascii_case("[script info]")
                || hidden_download_timing(line)
            {
                return Err(INVALID_SRT);
            }
            visible = visible || !strip_ass_and_html_tags(text).is_empty();
            caption_bytes += line.len() + 1;
            if caption_bytes > DOWNLOAD_CUE_BYTES {
                return Err(SRT_LIMIT);
            }
        }
        if caption_bytes == 0 {
            return Err(INVALID_SRT);
        }
        events.push((start, true, caption_bytes));
        events.push((end, false, caption_bytes));
    }
    if events.is_empty() || !visible {
        return Err(INVALID_SRT);
    }
    // Ends sort before starts at the same timestamp, so adjacent cues do not overlap.
    events.sort_unstable();
    let (mut active, mut bytes) = (0usize, 0usize);
    for (_, starts, caption_bytes) in events {
        if starts {
            active += 1;
            bytes += caption_bytes;
            if active > DOWNLOAD_ACTIVE_CUES || bytes > DOWNLOAD_ACTIVE_BYTES {
                return Err(SRT_LIMIT);
            }
        } else {
            active -= 1;
            bytes -= caption_bytes;
        }
    }
    Ok(())
}

fn strip_prefix_ignore_ascii_case<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    let head = line.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &line[prefix.len()..])
}

fn ass_format_columns(rest: &str) -> Vec<&str> {
    rest.split(',').take(65).map(str::trim).collect()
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
        if let Some(rest) = strip_prefix_ignore_ascii_case(line, "Format:") {
            let cols = ass_format_columns(rest);
            total_cols = cols.len();
            if total_cols > 64 {
                start_idx = None;
                end_idx = None;
                text_idx = None;
                continue;
            }
            start_idx = cols.iter().position(|c| c.eq_ignore_ascii_case("start"));
            end_idx = cols.iter().position(|c| c.eq_ignore_ascii_case("end"));
            text_idx = cols.iter().position(|c| c.eq_ignore_ascii_case("text"));
            continue;
        }
        if let Some(rest) = strip_prefix_ignore_ascii_case(line, "Dialogue:") {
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
    let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
    let mut block: Vec<&str> = Vec::new();
    for line in normalized.lines().chain(std::iter::once("")) {
        if line.trim().is_empty() {
            if let Some(cue) = parse_srt_vtt_block(&block) {
                cues.push(cue);
            }
            block.clear();
        } else {
            block.push(line.trim());
        }
    }
    cues
}

fn parse_srt_vtt_block(lines: &[&str]) -> Option<SubtitleCue> {
    let (first, rest) = lines.split_first()?;
    let (timing_line, text_lines) = if first.contains("-->") {
        (*first, rest)
    } else {
        let (second, rest) = rest.split_first()?;
        if !second.contains("-->") {
            return None;
        }
        (*second, rest)
    };
    let (start, end) = parse_srt_vtt_timing(timing_line)?;
    let text = strip_ass_and_html_tags(&text_lines.join(" "));
    if text.is_empty() {
        return None;
    }
    Some(SubtitleCue {
        start_secs: start,
        end_secs: end,
        text,
    })
}

fn parse_srt_vtt_timing(line: &str) -> Option<(f64, f64)> {
    let (lhs, rhs) = line.split_once("-->")?;
    let start = parse_srt_vtt_time(lhs.trim())?;
    let rhs_time = rhs.split_whitespace().next().unwrap_or("");
    let end = parse_srt_vtt_time(rhs_time).filter(|&end| end > start)?;
    Some((start, end))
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
    let parts: Vec<&str> = clean.splitn(4, ':').collect();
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

const SNIPPET_SCALARS: usize = 320;
const BEFORE_MATCH_SCALARS: usize = 24;

fn original_span(text: &str, lower_span: Range<usize>) -> Range<usize> {
    let mut lower_offset = 0;
    let mut start = 0;
    let mut end = text.len();
    for (offset, ch) in text.char_indices() {
        let next = lower_offset + ch.to_lowercase().map(char::len_utf8).sum::<usize>();
        if lower_offset <= lower_span.start && lower_span.start < next {
            start = offset;
        }
        if lower_offset < lower_span.end && lower_span.end <= next {
            end = offset + ch.len_utf8();
            break;
        }
        lower_offset = next;
    }
    start..end
}

fn grapheme_span(text: &str, span: Range<usize>) -> Range<usize> {
    let mut start = span.start;
    let mut end = span.end;
    for (offset, grapheme) in text.grapheme_indices(true) {
        let next = offset + grapheme.len();
        if offset <= span.start && span.start < next {
            start = offset;
        }
        if offset < span.end && span.end <= next {
            end = next;
            break;
        }
    }
    start..end
}

fn excerpt(text: &str, lower_span: Range<usize>) -> (String, Range<usize>) {
    let focus = grapheme_span(text, original_span(text, lower_span));
    if text.chars().take(SNIPPET_SCALARS + 1).count() <= SNIPPET_SCALARS {
        return (text.to_owned(), focus);
    }

    let mut start = focus.start;
    let mut context = BEFORE_MATCH_SCALARS;
    for grapheme in text[..focus.start].graphemes(true).rev() {
        let scalars = grapheme.chars().take(context + 1).count();
        if scalars > context {
            break;
        }
        start -= grapheme.len();
        context -= scalars;
    }
    let mut snippet = String::new();
    if start > 0 {
        snippet.push('…');
    }
    let prefix = snippet.len();
    let mut used = usize::from(start > 0);
    let mut copied_end = start;
    for grapheme in text[start..].graphemes(true) {
        let remaining = SNIPPET_SCALARS - used;
        let scalars = grapheme.chars().take(remaining + 1).count();
        let needs_suffix = copied_end + grapheme.len() < text.len();
        if scalars > remaining.saturating_sub(usize::from(needs_suffix)) {
            break;
        }
        snippet.push_str(grapheme);
        copied_end += grapheme.len();
        used += scalars;
    }
    let range =
        prefix + focus.start.min(copied_end) - start..prefix + focus.end.min(copied_end) - start;
    if copied_end < text.len() {
        snippet.push('…');
    }
    (snippet, range)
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
        if let Some(start) = low.find(&q) {
            exact.push((cue, start..start + q.len()));
            if exact.len() == limit {
                break;
            }
        } else if token_hits.len() < limit
            && tokens.len() > 1
            && let Some((first, last)) =
                tokens
                    .iter()
                    .try_fold((usize::MAX, 0), |(first, last), token| {
                        let at = low.find(token)?;
                        Some((first.min(at), last.max(at + token.len())))
                    })
        {
            token_hits.push((cue, first..last));
        }
    }

    exact
        .into_iter()
        .chain(token_hits)
        .take(limit)
        .map(|(c, span)| {
            let (snippet, range) = excerpt(&c.text, span);
            SearchMatch {
                start_sec: c.start_secs,
                timestamp_str: format_timestamp(c.start_secs),
                snippet,
                match_start_byte: range.start,
                match_end_byte: range.end,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn online_srt_counts_concurrent_events_and_raw_text_without_restricting_adjacent_cues() {
        let cue = |n, start, end, text: &str| format!("{n}\n{start} --> {end}\n{text}\n\n");
        let valid = "\u{feff}1\r\n00:00:00,000 --> 00:00:02,000\r\n<i>Été</i>\r\n世界\r\n\r\n2\r\n00:00:01.000 --> 00:00:03.000 X1:10 X2:120 Y1:10 Y2:40\r\nA --> B";
        assert_eq!(validate_downloaded_srt(valid), Ok(()));
        let mut exact = String::new();
        for n in 1..=DOWNLOAD_ACTIVE_CUES {
            exact.push_str(&cue(n, "00:00:02,000", "00:00:03,000", "second"));
            exact.push_str(&cue(
                n + DOWNLOAD_ACTIVE_CUES,
                "00:00:01,000",
                "00:00:02,000",
                "first",
            ));
        }
        assert_eq!(validate_downloaded_srt(&exact), Ok(()));
        exact.push_str(&cue(99, "00:00:01,500", "00:00:02,500", "overlap"));
        assert_eq!(validate_downloaded_srt(&exact), Err(SRT_LIMIT));
        let raw = format!("{{{}}}x", "a".repeat(14_000));
        let layers: String = (1..=5)
            .map(|n| cue(n, "00:00:01,000", "00:00:02,000", &raw))
            .collect();
        assert_eq!(validate_downloaded_srt(&layers), Err(SRT_LIMIT));
        let layers: String = (1..=4)
            .map(|n| cue(n, "00:00:01,000", "00:00:02,000", &raw))
            .collect();
        assert_eq!(validate_downloaded_srt(&layers), Ok(()));
    }

    #[test]
    fn online_srt_distinguishes_dialogue_arrows_from_hidden_timing() {
        let caption = |line: &str| format!("1\n00:00:00,000 --> 00:00:02,000\nFirst\n{line}\nLast");
        for line in [
            "Time: A --> B",
            "- Time: A --> B",
            "2026 note: A --> B",
            "Time: 00:00:00,500 --> 00:00:01,500",
        ] {
            assert_eq!(validate_downloaded_srt(&caption(line)), Ok(()), "{line}");
        }
        for line in [
            "+0:00:00,500 --> 0:00:01,500",
            "-0:00:00,500 --> 0:00:01,500",
            " 0:00:00,500 --> 0:00:01,500",
            "00:00:00,000 --> nonsense",
        ] {
            assert_eq!(
                validate_downloaded_srt(&caption(line)),
                Err(INVALID_SRT),
                "{line}"
            );
        }
        let padding = format!("A --> B{}", "x".repeat(4095 - "A --> B".len()));
        let long_line = format!("{padding}00:00:00,500 --> 00:00:01,500");
        assert_eq!(
            validate_downloaded_srt(&caption(&long_line)),
            Err(INVALID_SRT)
        );
    }

    #[test]
    fn online_srt_rejects_unbounded_total_cues_and_hidden_timing() {
        let timestamp = |secs: usize| {
            format!(
                "{:02}:{:02}:{:02},000",
                secs / 3600,
                (secs / 60) % 60,
                secs % 60
            )
        };
        let many: String = (0..DOWNLOAD_CUES)
            .map(|n| {
                format!(
                    "{}\n{} --> {}\nx\n\n",
                    n + 1,
                    timestamp(n),
                    timestamp(n + 1)
                )
            })
            .collect();
        assert!(many.len() < DOWNLOAD_BYTES);
        assert_eq!(validate_downloaded_srt(&many), Ok(()));
        let too_many = format!(
            "{many}99999\n{} --> {}\nx\n",
            timestamp(DOWNLOAD_CUES),
            timestamp(DOWNLOAD_CUES + 1)
        );
        assert_eq!(validate_downloaded_srt(&too_many), Err(SRT_LIMIT));
        for bad in [
            "1\n00:00:00,000 --> 00:00:01,000\nGood\n2\n00:00:00,000 --> 00:00:01,000\nHidden",
            "1\n00:00:00,000 --> 00:00:01,000\nGood\n\n2\n00:00:02,000 --> nonsense\nBad",
            "1\n00:00:00,000 --> 00:00:01,000\n<i></i>",
        ] {
            assert_eq!(validate_downloaded_srt(bad), Err(INVALID_SRT), "{bad}");
        }
    }

    #[test]
    fn ass_format_column_scan_is_bounded_before_allocation_and_recovers_after_invalid_format() {
        let commas = ",".repeat(4_000_000);
        assert_eq!(ass_format_columns(&commas).len(), 65);
        let ass = format!(
            "[Events]\nFormat: Start,End,Text\nDialogue: 0:00:01,0:00:02,Before\nFormat: Start,End,Text{commas}\nDialogue: 0:00:01,0:00:02,Rejected\nFormat: Start,Text,End\nDialogue: 0:00:01,After, with comma,0:00:02"
        );
        let cues = parse_ass(&ass);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].text, "Before");
        assert_eq!(cues[1].text, "After, with comma");
    }

    #[test]
    fn ass_text_between_timestamps_preserves_commas() {
        let cues =
            parse_ass("[Events]\nFormat: Start, Text, End\nDialogue: 0:00:01,Été, 世界,0:00:02");
        assert_eq!(search_cues(&cues, "été", 1)[0].snippet, "Été, 世界");
    }

    #[test]
    fn subtitle_format_is_determined_before_dialogue_text() {
        let srt = "1\n00:00:01,000 --> 00:00:03,000\nThe [Events] calendar is ready.";
        assert_eq!(validate_downloaded_srt(srt), Ok(()));
        assert_eq!(search_cues(&parse_subtitles(srt), "calendar", 12).len(), 1);
        for cue in [
            "1\n00:00:01,000 --> 00:00:03,000\n[Events]\nCalendar",
            "[Events]\n00:00:01,000 --> 00:00:03,000\nCalendar",
            "WEBVTT title\n\n00:01.000 --> 00:03.000\n[Script Info]\n[Events] Calendar",
        ] {
            let hits = search_cues(&parse_subtitles(cue), "calendar", 12);
            assert_eq!(hits.len(), 1, "{cue}");
            assert_eq!(hits[0].start_sec, 1.);
        }
        for ass in [
            "\u{feff}; 00:00:01,000 --> 00:00:03,000\n\n[Script Info]\nTitle: Test\n[Events]\nFormat: Start, End, Text\nDialogue: 0:00:01,0:00:03,Calendar",
            "; Comment\n[events]\nFormat: Start, End, Text\nDialogue: 0:00:01,0:00:03,Calendar",
        ] {
            let cues = parse_subtitles(ass);
            assert_eq!(cues.len(), 1, "{ass}");
            assert_eq!(cues[0].text, "Calendar");
        }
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
    fn long_dialogue_excerpts_retain_the_search_match() {
        let cues = [
            SubtitleCue {
                start_secs: 7.0,
                end_secs: 8.0,
                text: format!(
                    "{}red door and the blue key at the end",
                    "Unrelated dialogue. ".repeat(50)
                ),
            },
            SubtitleCue {
                start_secs: 12.0,
                end_secs: 13.0,
                text: format!("{}red key", "Earlier text. ".repeat(90)),
            },
        ];
        let ranked = search_cues(&cues, "red key", 2);
        assert_eq!(
            ranked.iter().map(|c| c.start_sec).collect::<Vec<_>>(),
            [12.0, 7.0]
        );
        assert!(
            ranked[0].snippet.contains("red key"),
            "exact match hidden from excerpt"
        );
        assert!(
            ranked[1].snippet.contains("red door") && ranked[1].snippet.contains("blue key"),
            "token matches hidden from excerpt"
        );
        assert!(
            ranked
                .iter()
                .all(|c| c.snippet.starts_with('…') && c.snippet.chars().count() <= 320)
        );
        assert_eq!(
            &ranked[0].snippet[ranked[0].match_start_byte..ranked[0].match_end_byte],
            "red key"
        );
        assert_eq!(
            &ranked[1].snippet[ranked[1].match_start_byte..ranked[1].match_end_byte],
            "red door and the blue key"
        );
    }

    #[test]
    fn excerpt_spans_preserve_original_unicode_and_graphemes() {
        let cue = |text: String| SubtitleCue {
            start_secs: 2.0,
            end_secs: 3.0,
            text,
        };
        for (text, query, original) in [
            (
                format!("{}İstanbul and cafe\u{301} after", "İ earlier ".repeat(100)),
                "i\u{307}stanbul",
                "İstanbul",
            ),
            (format!("{}ΟΣ at the end", "世界 ".repeat(150)), "ος", "ΟΣ"),
            (
                format!("{}cafe\u{301} and Bengali বাংলা", "a ".repeat(200)),
                "e",
                "e\u{301}",
            ),
            (format!("{}বাংলা and 👩‍💻", "先 ".repeat(180)), "বাংলা", "বাংলা"),
            (format!("{}👩‍💻 works", "先 ".repeat(180)), "💻", "👩‍💻"),
        ] {
            // The first single-letter match is intentionally within 'café' in this fixture.
            let hits = search_cues(&[cue(text)], query, 1);
            let hit = &hits[0];
            assert_eq!(
                &hit.snippet[hit.match_start_byte..hit.match_end_byte],
                original
            );
            assert!(hit.snippet.chars().count() <= SNIPPET_SCALARS);
            assert!(hit.snippet.is_char_boundary(hit.match_start_byte));
            assert!(hit.snippet.is_char_boundary(hit.match_end_byte));
        }
        let huge = cue(format!("x{}", "\u{301}".repeat(800)));
        let hit = &search_cues(&[huge], "x", 1)[0];
        assert!(hit.snippet.chars().count() <= SNIPPET_SCALARS);
        assert_eq!(hit.match_start_byte, hit.match_end_byte);
        assert_eq!(hit.snippet, "…");
    }

    #[test]
    fn blank_line_with_spaces_splits_srt_cues() {
        let srt = "1\n00:00:01,000 --> 00:00:03,000\nFirst line\n   \n2\n00:00:04,000 --> 00:00:06,000\nSecond line\n\t\n3\n00:00:07,000 --> 00:00:09,000\nThird line\n";
        let cues = parse_subtitles(srt);
        assert_eq!(cues.len(), 3);
        assert_eq!(cues[0].text, "First line");
        assert_eq!(cues[1].text, "Second line");
        assert_eq!(cues[2].text, "Third line");
    }

    #[test]
    fn ass_format_and_dialogue_are_case_insensitive() {
        let ass = "[script info]\nTitle: Test\n\n[events]\nformat: layer, start, end, style, text\ndialogue: 0,0:00:01.00,0:00:03.00,Default,Hello there\nDIALOGUE: 0,0:00:04.00,0:00:06.00,Default,Second line\n";
        let cues = parse_subtitles(ass);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].text, "Hello there");
        assert_eq!(cues[1].text, "Second line");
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
