use crate::{CANCEL, reader::BLOCK};
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::Ordering;
use std::time::Duration;
#[path = "../../crates/plugin/src/buffer/validation.rs"]
mod validation;
use validation::{Failure, Identity, validate};

const BATCH: usize = 4 * BLOCK;

pub struct Remote {
    agent: ureq::Agent,
    url: String,
    identity: Option<Identity>,
    pos: u64,
    window: Vec<u8>,
    start: u64,
    sequential: u64,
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
            window: Vec::new(),
            start: 0,
            sequential: 0,
            failed: false,
        };
        let mut buf = vec![0; BLOCK];
        let n = source.fetch(&mut buf)?;
        buf.truncate(n);
        source.window = buf;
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
        let mut end = self.pos + dst.len() as u64 - 1;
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
            return Err(validation::failure(
                resp.status().as_u16(),
                resp.headers().get("retry-after"),
            ));
        }
        let (id, n) = validate(resp.headers(), self.pos, self.identity.as_ref(), dst.len())?;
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
        if self.failed || CANCEL.load(Ordering::Acquire) {
            return Err(io::Error::other("Range stopped"));
        }
        if dst.is_empty() {
            return Ok(0);
        }
        let size = self
            .identity
            .as_ref()
            .ok_or(io::ErrorKind::InvalidData)?
            .size;
        if self.pos >= size {
            return Ok(0);
        }
        if self.pos < self.start || self.pos >= self.start + self.window.len() as u64 {
            if !self.pos.is_multiple_of(BLOCK as u64) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let len = if self.sequential == self.pos {
                BATCH
            } else {
                BLOCK
            };
            let mut buf = std::mem::take(&mut self.window);
            buf.resize(len, 0);
            let n = self.fetch(&mut buf)?;
            buf.truncate(n);
            self.window = buf;
            self.start = self.pos;
        }
        let offset = (self.pos - self.start) as usize;
        let n = dst.len().min(self.window.len() - offset);
        dst[..n].copy_from_slice(&self.window[offset..offset + n]);
        self.pos += n as u64;
        self.sequential = self.pos;
        Ok(n)
    }
}
