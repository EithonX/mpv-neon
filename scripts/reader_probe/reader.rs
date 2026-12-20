use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};

pub const BLOCK: usize = 64 * 1024;
const SLOTS: usize = 4;
pub const CAPACITY: u64 = (BLOCK * SLOTS) as u64;

pub struct Ring<R> {
    source: R,
    disk: Option<File>,
    tags: [Option<u64>; SLOTS],
    buffer: Vec<u8>,
    hot: Option<u64>,
    pos: u64,
    pub size: u64,
    pub hits: u64,
    pub fills: u64,
}

impl<R: Read + Seek> Ring<R> {
    pub fn new(source: R, size: u64, disk: File) -> Self {
        Self {
            source,
            disk: Some(disk),
            tags: [None; SLOTS],
            buffer: vec![0; BLOCK],
            hot: None,
            pos: 0,
            size,
            hits: 0,
            fills: 0,
        }
    }

    pub fn seek(&mut self, offset: i64) -> i64 {
        if offset < 0 || offset as u64 > self.size {
            return -1;
        }
        self.pos = offset as u64;
        offset
    }

    pub fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        if dst.is_empty() || self.pos == self.size {
            return Ok(0);
        }
        let block = self.pos / BLOCK as u64;
        let start = block * BLOCK as u64;
        let slot = (block % SLOTS as u64) as usize;
        let offset = (self.pos - start) as usize;
        let len = (self.size - start).min(BLOCK as u64) as usize;
        let n = dst.len().min(len - offset);
        if self.hot == Some(block) {
            dst[..n].copy_from_slice(&self.buffer[offset..offset + n]);
            self.hits += 1;
            self.pos += n as u64;
            return Ok(n);
        }
        self.hot = None;
        let base = (slot * BLOCK) as u64;
        if self.tags[slot] == Some(block)
            && let Some(file) = self.disk.as_mut()
        {
            if file
                .seek(SeekFrom::Start(base))
                .and_then(|_| file.read_exact(&mut self.buffer[..len]))
                .is_ok()
            {
                self.hot = Some(block);
                dst[..n].copy_from_slice(&self.buffer[offset..offset + n]);
                self.pos += n as u64;
                self.hits += 1;
                return Ok(n);
            }
            self.disk = None;
        }
        self.source.seek(SeekFrom::Start(start))?;
        self.source.read_exact(&mut self.buffer[..len])?;
        self.hot = Some(block);
        dst[..n].copy_from_slice(&self.buffer[offset..offset + n]);
        self.pos += n as u64;
        self.tags[slot] = None;
        if let Some(file) = self.disk.as_mut() {
            if file
                .seek(SeekFrom::Start(base))
                .and_then(|_| file.write_all(&self.buffer[..len]))
                .is_ok()
            {
                self.tags[slot] = Some(block);
                self.fills += 1;
            } else {
                self.disk = None;
            }
        }
        Ok(n)
    }

    pub fn footprint(&self) -> Option<u64> {
        self.disk.as_ref()?.metadata().ok().map(|m| m.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn wraps_and_rewinds_without_aliasing() {
        let data: Vec<_> = (0..BLOCK * 17 + 33).map(|i| (i % 251) as u8).collect();
        let path = std::env::temp_dir().join(format!("ring-{}", std::process::id()));
        let disk = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        let mut r = Ring::new(Cursor::new(&data), data.len() as u64, disk);
        let mut buf = vec![0; 8193];
        for pos in (0..data.len())
            .step_by(6011)
            .chain([0, BLOCK * 17, BLOCK * 4, 1, 1, data.len()])
        {
            assert_eq!(r.seek(pos as i64), pos as i64);
            let n = r.read(&mut buf).unwrap();
            assert_eq!(buf[..n], data[pos..pos + n]);
            assert_eq!(n == 0, pos == data.len());
            assert!(r.footprint().unwrap() <= CAPACITY);
        }
        assert!(r.hits > 0 && r.fills > SLOTS as u64);
        assert_eq!(r.seek(-1), -1);
        assert_eq!(r.seek(data.len() as i64 + 1), -1);
        drop(r);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn large_offset_and_write_failure() {
        let path = std::env::temp_dir().join(format!("offset-{}", std::process::id()));
        let mut data = File::options()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let pos = 60_i64 << 30;
        data.seek(SeekFrom::Start(pos as u64)).unwrap();
        data.write_all(b"end").unwrap();
        let mut r = Ring::new(data, pos as u64 + 3, File::open(&path).unwrap());
        assert_eq!(r.seek(pos), pos);
        let mut buf = [0; 4];
        assert_eq!(r.read(&mut buf).unwrap(), 3);
        assert_eq!(&buf[..3], b"end");
        assert!(r.footprint().is_none());
        assert_eq!(r.seek(pos + 1), pos + 1);
        assert_eq!(r.read(&mut buf).unwrap(), 2);
        assert_eq!(&buf[..2], b"nd");
        assert_eq!(r.hits, 1);
        drop(r);
        std::fs::remove_file(path).unwrap();
    }
}
