use crate::{CANCEL, reader::BLOCK};
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::Ordering;
use std::time::Duration;
use ureq::http::HeaderMap;

struct Identity {
    tag: String,
    size: u64,
}

#[derive(Debug, PartialEq)]
enum Failure {
    Invalid,
    Transport,
    Stopped,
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

fn validate(
    headers: &HeaderMap,
    offset: u64,
    known: Option<&Identity>,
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
    if tag.len() > 256 || inner.bytes().any(|b| b == b'"' || b <= 32 || b == 127) {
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
    let len = (total - offset).min(BLOCK as u64);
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

pub struct Remote {
    agent: ureq::Agent,
    url: String,
    identity: Option<Identity>,
    pos: u64,
    first: Option<Vec<u8>>,
    failed: bool,
}

impl Remote {
    pub fn connect(port: u16) -> io::Result<(Self, u64)> {
        let agent = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_millis(1250)))
            .timeout_recv_body(Some(Duration::from_millis(500)))
            .build()
            .new_agent();
        let mut source = Self {
            agent,
            url: format!("http://127.0.0.1:{port}/video?sig=a%2Fb%2Bc&v=1&v=2"),
            identity: None,
            pos: 0,
            first: None,
            failed: false,
        };
        let mut buf = vec![0; BLOCK];
        let n = source.fetch(&mut buf)?;
        buf.truncate(n);
        source.first = Some(buf);
        let size = source
            .identity
            .as_ref()
            .ok_or(io::ErrorKind::InvalidData)?
            .size;
        Ok((source, size))
    }

    fn attempt(&mut self, dst: &mut [u8]) -> Result<usize, Failure> {
        if CANCEL.load(Ordering::Acquire) {
            return Err(Failure::Stopped);
        }
        let mut end = self.pos + BLOCK as u64 - 1;
        if let Some(id) = &self.identity {
            end = end.min(id.size - 1);
        }
        let mut req = self
            .agent
            .get(&self.url)
            .header("Accept-Encoding", "identity")
            .header("Range", format!("bytes={}-{end}", self.pos));
        if let Some(id) = &self.identity {
            req = req.header("If-Range", &id.tag);
        }
        let mut resp = req.call().map_err(|_| Failure::Transport)?;
        if resp.status().as_u16() != 206 {
            return Err(Failure::Invalid);
        }
        let (id, n) = validate(resp.headers(), self.pos, self.identity.as_ref())?;
        let mut body = resp.body_mut().as_reader();
        for part in dst.get_mut(..n).ok_or(Failure::Invalid)?.chunks_mut(8192) {
            if CANCEL.load(Ordering::Acquire) {
                return Err(Failure::Stopped);
            }
            body.read_exact(part).map_err(|_| Failure::Transport)?;
        }
        if CANCEL.load(Ordering::Acquire) {
            return Err(Failure::Stopped);
        }
        self.identity = Some(id);
        Ok(n)
    }

    fn fetch(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        if self.failed {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let result = match self.attempt(dst) {
            Err(Failure::Transport)
                if self.identity.is_some() && !CANCEL.load(Ordering::Acquire) =>
            {
                std::thread::sleep(Duration::from_millis(100));
                self.attempt(dst)
            }
            other => other,
        };
        result.map_err(|_| {
            self.failed = true;
            io::Error::other("Range unavailable")
        })
    }
}

impl Seek for Remote {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let SeekFrom::Start(pos) = to else {
            return Err(io::ErrorKind::Unsupported.into());
        };
        if !pos.is_multiple_of(BLOCK as u64)
            || !self.identity.as_ref().is_some_and(|v| pos < v.size)
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.pos = pos;
        Ok(pos)
    }
}
impl Read for Remote {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        let n = if self.pos == 0
            && let Some(first) = self.first.take()
        {
            dst.get_mut(..first.len())
                .ok_or(io::ErrorKind::InvalidInput)?
                .copy_from_slice(&first);
            first.len()
        } else {
            self.fetch(dst)?
        };
        self.pos += n as u64;
        Ok(n)
    }
}
