use super::storage::BLOCK;
use super::validation::{Failure, Identity, failure, validate};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub struct Origin {
    agent: ureq::Agent,
    url: String,
    identity: Option<Identity>,
}

impl Origin {
    pub fn new(url: String) -> Self {
        let agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(5)))
            .timeout_connect(Some(Duration::from_secs(3)))
            .build()
            .new_agent();
        Self {
            agent,
            url,
            identity: None,
        }
    }
    pub fn size(&self) -> u64 {
        self.identity.as_ref().map_or(0, |id| id.size)
    }
    pub fn validator(&self) -> Option<&str> {
        self.identity.as_ref().map(|v| v.tag.as_str())
    }
    pub fn read(
        &mut self,
        index: u64,
        blocks: usize,
        stop: &AtomicBool,
    ) -> Result<Vec<u8>, Failure> {
        if stop.load(Ordering::Acquire) {
            return Err(Failure::Stopped);
        }
        let offset = index * BLOCK as u64;
        let requested = BLOCK * blocks;
        let mut end = offset + requested as u64 - 1;
        if let Some(id) = &self.identity {
            end = end.min(id.size - 1);
        }
        let mut request = self
            .agent
            .get(&self.url)
            .header("Accept-Encoding", "identity")
            .header("Range", format!("bytes={offset}-{end}"));
        if let Some(id) = &self.identity {
            request = request.header("If-Range", &id.tag);
        }
        let mut response = request.call().map_err(|_| Failure::Transport)?;
        if response.status().as_u16() != 206 {
            return Err(failure(
                response.status().as_u16(),
                response.headers().get("retry-after"),
            ));
        }
        let (id, len) = validate(
            response.headers(),
            offset,
            self.identity.as_ref(),
            requested,
        )?;
        let mut body = response.body_mut().as_reader();
        let mut data = vec![0; len];
        for part in data.chunks_mut(32768) {
            if stop.load(Ordering::Acquire) {
                return Err(Failure::Stopped);
            }
            body.read_exact(part).map_err(|_| Failure::Transport)?;
        }
        self.identity = Some(id);
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn busy_retry_is_bounded_and_access_errors_never_spin() {
        assert_eq!(failure(503, Some(&"3".parse().unwrap())), Failure::Busy(3));
        for value in ["120", "next week"] {
            assert_eq!(
                failure(503, Some(&value.parse().unwrap())),
                Failure::Limited
            );
        }
        assert_eq!(failure(429, None), Failure::Limited);
        assert_eq!(failure(403, None), Failure::Denied);
        assert_eq!(failure(410, None), Failure::Gone);
        assert_eq!(failure(200, None), Failure::Invalid);
    }
}
