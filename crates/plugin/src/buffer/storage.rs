use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub const BLOCK: usize = 1024 * 1024;
const MIB: u64 = BLOCK as u64;

fn allowance(free: u64, total: u64) -> usize {
    let available = free.saturating_sub((2048 * MIB).max(total / 20));
    (available / (10 * MIB)).min(1024) as usize
}

#[cfg(unix)]
fn space(path: &Path) -> io::Result<usize> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: path is terminated and the output is read only on success.
    if unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let stats = unsafe { stats.assume_init() };
    fn bytes(blocks: impl Into<u64>, unit: impl Into<u64>) -> u64 {
        blocks.into().saturating_mul(unit.into())
    }
    Ok(allowance(
        bytes(stats.f_bavail, stats.f_frsize),
        bytes(stats.f_blocks, stats.f_frsize),
    ))
}

#[cfg(windows)]
fn space(path: &Path) -> io::Result<usize> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let (mut free, mut total) = (0, 0);
    // SAFETY: the UTF-16 path and both output pointers live through this call.
    if unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, &mut total, std::ptr::null_mut()) }
        == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(allowance(free, total))
}

pub struct Storage {
    file: File,
    _lease: File,
    dir: PathBuf,
    space: fn(&Path) -> io::Result<usize>,
    pub slots: usize,
}

impl Storage {
    #[cfg(test)]
    pub fn read_only_fixture() -> Self {
        let file = File::open(std::env::current_exe().unwrap()).unwrap();
        Self {
            _lease: file.try_clone().unwrap(),
            file,
            dir: std::env::temp_dir(),
            space,
            slots: 4,
        }
    }
    pub fn open() -> io::Result<Self> {
        Self::open_at(&std::env::temp_dir(), space)
    }
    pub(super) fn open_at(dir: &Path, space: fn(&Path) -> io::Result<usize>) -> io::Result<Self> {
        let mut opts = OpenOptions::new();
        opts.read(true).write(true);
        #[cfg(unix)]
        let dir = {
            use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
            // SAFETY: geteuid takes no arguments.
            let uid = unsafe { libc::geteuid() };
            let dir = dir.join(format!("neon-buffer-{uid}"));
            match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                _ => {}
            }
            let meta = dir.symlink_metadata()?;
            if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            opts.mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            dir
        };
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            opts.share_mode(0);
        }
        #[cfg(windows)]
        let dir = dir.to_path_buf();
        let lease = opts.create(true).open(dir.join("neon-buffer-v1.lock"))?;
        if !lease.metadata()?.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        lease.try_lock().map_err(io::Error::from)?;
        let slots = space(&dir)?;
        if slots < 32 {
            return Err(io::ErrorKind::StorageFull.into());
        }
        let name = dir.join(format!(
            "neon-{:032x}.tmp",
            super::nonce().map_err(|_| io::ErrorKind::Other)?
        ));
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_TEMPORARY, FILE_FLAG_DELETE_ON_CLOSE,
            };
            opts.custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
                .attributes(FILE_ATTRIBUTE_TEMPORARY);
        }
        let file = opts.create_new(true).open(&name)?;
        #[cfg(unix)]
        std::fs::remove_file(name)?;
        Ok(Self {
            file,
            _lease: lease,
            dir,
            space,
            slots,
        })
    }
    pub fn put(&mut self, index: u64, data: &[u8]) -> io::Result<()> {
        if index.is_multiple_of(8) && (self.space)(&self.dir)? < 4 {
            return Err(io::ErrorKind::StorageFull.into());
        }
        self.file
            .seek(SeekFrom::Start(index % self.slots as u64 * MIB))?;
        self.file.write_all(data)
    }
    pub fn get(&mut self, index: u64, data: &mut [u8]) -> io::Result<()> {
        self.file
            .seek(SeekFrom::Start(index % self.slots as u64 * MIB))?;
        self.file.read_exact(data)
    }
}

#[cfg(test)]
pub(super) fn fixture_dir() -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("neon-buffer-test-{:032x}", super::nonce().unwrap()));
    std::fs::create_dir(&dir).unwrap();
    dir
}

#[cfg(test)]
pub(super) fn fixture_space(_: &Path) -> io::Result<usize> {
    Ok(32)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn leaves_reserve_and_caps_each_volume() {
        assert_eq!(allowance(2048 * MIB, 20 * 1024 * MIB), 0);
        assert_eq!(allowance(4 * 1024 * MIB, 100 * 1024 * MIB), 0);
        assert_eq!(allowance(3048 * MIB, 10 * 1024 * MIB), 100);
        assert_eq!(allowance(20000 * MIB, 20000 * MIB), 1024);
    }

    #[test]
    fn x28_second_storage_lease_is_rejected_and_release_recovers() {
        let dir = fixture_dir();
        let first = Storage::open_at(&dir, fixture_space).unwrap();
        assert!(Storage::open_at(&dir, fixture_space).is_err());
        drop(first);
        assert!(Storage::open_at(&dir, fixture_space).is_ok());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
