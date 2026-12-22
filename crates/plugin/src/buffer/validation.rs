use ureq::http::HeaderMap;

pub struct Identity {
    pub tag: String,
    pub size: u64,
}

#[derive(Debug, PartialEq)]
pub enum Failure {
    Invalid,
    Transport,
    Busy(u64),
    Denied,
    Gone,
    Limited,
    Stopped,
}

pub fn failure(status: u16, retry: Option<&ureq::http::HeaderValue>) -> Failure {
    match status {
        401 | 403 => Failure::Denied,
        404 | 410 => Failure::Gone,
        429 => Failure::Limited,
        408 | 500 | 502 | 503 | 504 => match retry {
            None => Failure::Transport,
            Some(v) => match v.to_str().ok().and_then(|s| s.parse::<u64>().ok()) {
                Some(n @ 0..=5) => Failure::Busy(n),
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
