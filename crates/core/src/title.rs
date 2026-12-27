pub fn title_from_url(url: &str) -> Option<String> {
    let clean = url.split(['?', '#']).next().unwrap_or(url);
    let (_, authority_and_path) = clean.split_once("://")?;
    let (_, path) = authority_and_path.split_once('/')?;
    let seg = path.rsplit('/').next()?;
    if seg.is_empty() || seg.contains("://") {
        return None;
    }
    let decoded = percent_decode_utf8(seg);
    if decoded.contains(['/', '\\', '?', '#', '=', '&', ':', '\u{fffd}']) || decoded.len() > 512 {
        return None;
    }
    let sanitized = sanitize_filename(&decoded);
    let has_ext = sanitized.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty()
            && !opaque_url_stem(stem)
            && (1..=8).contains(&ext.len())
            && ext.chars().all(|c| c.is_ascii_alphanumeric())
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
        Some(sanitize_filename(name)).filter(|s| !s.is_empty())
    }
}

pub(crate) fn percent_decode_utf8(input: &str) -> String {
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

fn opaque_url_stem(stem: &str) -> bool {
    stem.split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
        .any(|part| part.len() >= 24)
}

pub(crate) fn opaque(s: &str) -> bool {
    s.split([' ', '.', '[', ']']).any(|part| {
        part.len() >= 24
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            && (part.bytes().any(|b| b.is_ascii_digit())
                || part.bytes().all(|b| b.is_ascii_hexdigit()))
    })
}

pub fn unsafe_display_char(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

fn sanitize_filename(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    base.chars()
        .filter(|c| !unsafe_display_char(*c))
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_display_labels_match_shared_ui_cases() {
        for line in include_str!("../tests/fixtures/url-title-cases.tsv").lines() {
            let (url, expected) = line.split_once('\t').unwrap();
            assert_eq!(
                title_from_url(url).as_deref(),
                (expected != "-").then_some(expected),
                "{url}"
            );
        }
    }

    #[test]
    fn url_labels_are_single_segments() {
        for tail in [
            "a%2fb.mkv",
            "a%5Cb.mkv",
            "show%3Fsignature%3Dabc.mkv",
            "1234567890abcdef12345678.mkv",
        ] {
            assert_eq!(title_from_url(&format!("https://cdn.test/{tail}")), None);
        }
        assert_eq!(
            title_from_url("https://cdn.test/雪+%252F%E2%80%AE.mkv?auth=x").as_deref(),
            Some("雪+%2F.mkv")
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
    fn mutated_percent_decoding_never_panics() {
        let alphabet: Vec<char> = "%0123456789abcdefABCDEFxyz.-_/\x00é".chars().collect();
        let mut state = 0xc2b2_ae3d_27d4_eb4fu64;
        let mut next = move || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as usize
        };
        for _ in 0..2000 {
            let len = next() % 40;
            let input: String = (0..len)
                .map(|_| alphabet[next() % alphabet.len()])
                .collect();
            let decoded = percent_decode_utf8(&input);
            assert!(decoded.len() <= input.len() + 2);
            let _ = title_from_url(&format!("https://cdn.example.com/{input}.mkv"));
        }
        assert_eq!(percent_decode_utf8("%41%42"), "AB");
        assert_eq!(percent_decode_utf8("%4"), "%4");
        assert_eq!(percent_decode_utf8("%zz"), "%zz");
        assert_eq!(percent_decode_utf8("100%"), "100%");
    }
}
