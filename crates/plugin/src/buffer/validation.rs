use crate::http_retry;
use std::time::SystemTime;
use ureq::http::HeaderMap;

pub const MAX_RETRY_SECS: u64 = 600;

pub struct Identity {
    pub tag: String,
    pub size: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Failure {
    Invalid,
    Transport,
    Busy(u64),
    Denied,
    Gone,
    Limited,
    Stopped,
}

impl Failure {
    pub fn reason(self) -> &'static str {
        match self {
            Self::Invalid => "identity",
            Self::Gone => "gone",
            Self::Denied => "denied",
            Self::Limited | Self::Busy(_) => "limited",
            Self::Transport | Self::Stopped => "transport",
        }
    }

    pub fn blocks_origin(self) -> bool {
        matches!(self, Self::Denied | Self::Gone | Self::Limited)
    }
}

pub fn failure(status: u16, retry: Option<&ureq::http::HeaderValue>) -> Failure {
    failure_at(status, retry, SystemTime::now())
}

fn failure_at(status: u16, retry: Option<&ureq::http::HeaderValue>, now: SystemTime) -> Failure {
    match status {
        401 | 403 => Failure::Denied,
        404 | 410 => Failure::Gone,
        429 | 408 | 500 | 502 | 503 | 504 => match retry {
            None if status == 429 => Failure::Limited,
            None => Failure::Transport,
            Some(v) => match v
                .to_str()
                .ok()
                .and_then(|value| http_retry::seconds(value, now))
            {
                Some(n @ 0..=MAX_RETRY_SECS) => Failure::Busy(n),
                _ => Failure::Limited,
            },
        },
        _ => Failure::Invalid,
    }
}

fn unique<'a>(headers: &'a HeaderMap, name: &str) -> Result<&'a str, Failure> {
    let mut values = headers.get_all(name).iter();
    let value = values
        .next()
        .ok_or(Failure::Invalid)?
        .to_str()
        .map_err(|_| Failure::Invalid)?;
    if values.next().is_some() {
        return Err(Failure::Invalid);
    }
    Ok(value)
}

pub fn validate(
    headers: &HeaderMap,
    offset: u64,
    known: Option<&Identity>,
    requested: usize,
) -> Result<(Identity, usize), Failure> {
    if headers.contains_key("transfer-encoding")
        || (headers.contains_key("content-encoding")
            && !unique(headers, "content-encoding")?.eq_ignore_ascii_case("identity"))
    {
        return Err(Failure::Invalid);
    }
    let tag = unique(headers, "etag")?;
    let inner = tag
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .ok_or(Failure::Invalid)?;
    if inner.is_empty()
        || tag.len() > 256
        || inner.bytes().any(|b| b == b'"' || b <= 32 || b == 127)
    {
        return Err(Failure::Invalid);
    }
    let range = unique(headers, "content-range")?;
    let total = range
        .split_once('/')
        .and_then(|(_, n)| n.parse::<u64>().ok())
        .ok_or(Failure::Invalid)?;
    if offset >= total
        || total > i64::MAX as u64
        || known.is_some_and(|id| id.size != total || id.tag != tag)
    {
        return Err(Failure::Invalid);
    }
    let len = (total - offset).min(requested as u64);
    if range != format!("bytes {offset}-{}/{total}", offset + len - 1)
        || unique(headers, "content-length")? != len.to_string()
    {
        return Err(Failure::Invalid);
    }
    Ok((
        Identity {
            size: total,
            tag: tag.into(),
        },
        len as usize,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use ureq::http::HeaderValue;

    #[test]
    fn x23_x24_reject_wrong_offsets_duplicate_or_changed_validators() {
        let mut headers = HeaderMap::new();
        headers.insert("content-length", "32".parse().unwrap());
        headers.insert("content-range", "bytes 32-63/128".parse().unwrap());
        assert!(validate(&headers, 32, None, 32).is_err());
        headers.insert("etag", r#""first""#.parse().unwrap());
        let (first, len) = validate(&headers, 32, None, 32).unwrap();
        assert_eq!(len, 32);
        assert!(validate(&headers, 0, Some(&first), 32).is_err());
        let mut duplicate = headers.clone();
        duplicate.append("content-range", "bytes 32-63/128".parse().unwrap());
        assert!(validate(&duplicate, 32, Some(&first), 32).is_err());
        for (key, bad) in [
            ("content-length", "31"),
            ("etag", r#""changed""#),
            ("etag", r#"W/"first""#),
            ("content-range", "bytes 32-63/129"),
            ("content-encoding", "gzip"),
        ] {
            let mut next = headers.clone();
            next.insert(key, bad.parse().unwrap());
            assert!(validate(&next, 32, Some(&first), 32).is_err());
        }
    }

    #[test]
    fn http_dates_and_long_delays_use_bounded_monotonic_seconds() {
        let date = httpdate::parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT").unwrap();
        let now = date - Duration::from_secs(120) + Duration::from_millis(100);
        for header in [
            "Sun, 06 Nov 1994 08:49:37 GMT",
            "Sunday, 06-Nov-94 08:49:37 GMT",
            "Sun Nov  6 08:49:37 1994",
        ] {
            let header = HeaderValue::from_str(header).unwrap();
            assert_eq!(failure_at(429, Some(&header), now), Failure::Busy(120));
            assert_eq!(
                failure_at(503, Some(&header), date + Duration::from_secs(1)),
                Failure::Busy(0)
            );
            assert_eq!(
                failure_at(503, Some(&header), date - Duration::from_secs(601)),
                Failure::Limited
            );
        }
    }

    #[test]
    fn x17_x18_x25_bound_retries_and_reject_full_body_on_seek() {
        let delay = HeaderValue::from_static("3");
        assert_eq!(failure(503, Some(&delay)), Failure::Busy(3));
        assert_eq!(failure(429, Some(&delay)), Failure::Busy(3));
        assert_eq!(failure(429, None), Failure::Limited);
        for status in [401, 403, 404, 410, 200] {
            assert!(matches!(
                failure(status, Some(&delay)),
                Failure::Denied | Failure::Gone | Failure::Limited | Failure::Invalid
            ));
        }
        assert_eq!(
            failure(429, Some(&HeaderValue::from_static("120"))),
            Failure::Busy(120)
        );
        for text in ["601", "-1", "+1", "not-a-date"] {
            for status in [429, 503] {
                assert_eq!(
                    failure(status, Some(&HeaderValue::from_str(text).unwrap())),
                    Failure::Limited
                );
            }
        }
    }
}
