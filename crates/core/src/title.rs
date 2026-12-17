/// Parses an HTTP `Content-Disposition` header, preferring RFC 5987 `filename*=` over `filename=`.
pub fn parse_content_disposition(header: &str) -> Option<String> {
    let mut ext_value: Option<String> = None;
    let mut plain_value: Option<String> = None;

    for raw_part in disposition_parts(header) {
        let part = raw_part.trim();
        let Some((key, val)) = part.split_once('=') else {
            continue;
        };
        let key_low = key.trim().to_ascii_lowercase();
        let val = val.trim();
        if key_low == "filename*" {
            if let Some(decoded) = decode_rfc5987(val) {
                ext_value = Some(decoded);
            }
        } else if key_low == "filename" {
            let unquoted = strip_quotes(val);
            if !unquoted.is_empty() {
                plain_value = Some(unquoted);
            }
        }
    }

    ext_value
        .or(plain_value)
        .map(|s| sanitize_filename(&s))
        .filter(|s| !s.is_empty())
}

pub fn title_from_url(url: &str) -> Option<String> {
    let clean = url.split(['?', '#']).next().unwrap_or(url);
    let (_, authority_and_path) = clean.split_once("://")?;
    let (_, path) = authority_and_path.split_once('/')?;
    let seg = path.rsplit('/').next()?;
    if seg.is_empty() || seg.contains("://") {
        return None;
    }
    let decoded = percent_decode_utf8(seg);
    let sanitized = sanitize_filename(&decoded);
    let has_ext = sanitized.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty() && !ext.is_empty() && ext.chars().all(|c| c.is_ascii_alphanumeric())
    });
    if sanitized.is_empty() || !has_ext {
        None
    } else {
        Some(sanitized)
    }
}

pub fn clean_local_basename(path: &str) -> Option<String> {
    let name = path.rsplit(['/', '\\']).next()?.trim();
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

fn disposition_parts(header: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    for (i, c) in header.char_indices() {
        if escaped {
            escaped = false;
        } else if quoted && c == '\\' {
            escaped = true;
        } else if c == '"' {
            quoted = !quoted;
        } else if c == ';' && !quoted {
            parts.push(&header[start..i]);
            start = i + 1;
        }
    }
    if !quoted {
        parts.push(&header[start..]);
    }
    parts
}

fn strip_quotes(s: &str) -> String {
    let trimmed = s.trim();
    if let Some(inner) = trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        let mut out = String::new();
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else {
                out.push(c);
            }
        }
        out
    } else {
        trimmed.to_string()
    }
}

fn decode_rfc5987(val: &str) -> Option<String> {
    let stripped = strip_quotes(val);
    let mut parts = stripped.splitn(3, '\'');
    let charset = parts.next()?;
    let _lang = parts.next()?;
    let encoded = parts.next()?;
    let mut decoded = Vec::with_capacity(encoded.len());
    let bytes = encoded.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = hex_val(*bytes.get(i + 1)?)?;
            let lo = hex_val(*bytes.get(i + 2)?)?;
            decoded.push((hi << 4) | lo);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    if charset.eq_ignore_ascii_case("utf-8") {
        String::from_utf8(decoded).ok()
    } else if charset.eq_ignore_ascii_case("iso-8859-1") {
        Some(decoded.into_iter().map(char::from).collect())
    } else {
        None
    }
}

pub fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn sanitize_filename(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    base.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rfc5987_utf8_over_plain_filename() {
        let header = "attachment; filename=\"fallback.mkv\"; filename*=UTF-8''%E3%82%A2%E3%83%8B%E3%83%A1%2001.mkv";
        assert_eq!(
            parse_content_disposition(header).as_deref(),
            Some("アニメ 01.mkv")
        );
    }

    #[test]
    fn parses_quoted_and_unquoted_content_disposition() {
        assert_eq!(
            parse_content_disposition("inline; filename=\"Movie (2025).mkv\"").as_deref(),
            Some("Movie (2025).mkv")
        );
        assert_eq!(
            parse_content_disposition("attachment; filename=Episode_02.mp4").as_deref(),
            Some("Episode_02.mp4")
        );
    }

    #[test]
    fn title_from_url_requires_file_extension() {
        assert_eq!(
            title_from_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
            None
        );
        assert_eq!(title_from_url("https://example.com/embed"), None);
        assert_eq!(title_from_url("https://example.com"), None);
        assert_eq!(title_from_url("https://example.com/stream"), None);
        assert_eq!(
            title_from_url("https://cdn.example.com/Anime%2001.mkv").as_deref(),
            Some("Anime 01.mkv")
        );
    }

    #[test]
    fn quoted_semicolon_and_literal_percent_are_preserved() {
        assert_eq!(
            parse_content_disposition("attachment; filename=\"A; B%20.mkv\"").as_deref(),
            Some("A; B%20.mkv")
        );
    }
    #[test]
    fn unsupported_extended_charset_falls_back() {
        assert_eq!(
            parse_content_disposition("attachment; filename=movie.mkv; filename*=UNKNOWN''%FF.mkv")
                .as_deref(),
            Some("movie.mkv")
        );
    }
}
