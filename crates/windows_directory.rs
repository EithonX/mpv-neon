use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_ID_INFO, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FileIdInfo, GetFileInformationByHandleEx,
};

#[derive(Debug)]
pub struct DirectoryIdentity {
    _handle: File,
    volume: u64,
    id: [u8; 16],
}

impl DirectoryIdentity {
    pub fn capture(path: &Path) -> io::Result<Self> {
        let handle = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let metadata = handle.metadata()?;
        if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut identity = FILE_ID_INFO::default();
        // The open directory handle and correctly sized writable output buffer are live.
        let result = unsafe {
            GetFileInformationByHandleEx(
                handle.as_raw_handle(),
                FileIdInfo,
                (&mut identity as *mut FILE_ID_INFO).cast(),
                std::mem::size_of::<FILE_ID_INFO>() as u32,
            )
        };
        if result == 0 {
            return Err(io::Error::last_os_error());
        }
        if identity.FileId.Identifier == [0; 16] {
            return Err(io::ErrorKind::Unsupported.into());
        }
        Ok(Self {
            _handle: handle,
            volume: identity.VolumeSerialNumber,
            id: identity.FileId.Identifier,
        })
    }
}

impl PartialEq for DirectoryIdentity {
    fn eq(&self, other: &Self) -> bool {
        (self.volume, self.id) == (other.volume, other.id)
    }
}

impl Eq for DirectoryIdentity {}
