use std::io::Read;
use std::path::Path;

pub fn trust_bundle(path: &Path) -> Result<ureq::tls::TlsConfig, &'static str> {
    use ureq::tls::{PemItem, TlsConfig, parse_pem};
    const LIMIT: u64 = 2 * 1024 * 1024;
    const INVALID: &str = "Invalid CA bundle";
    if !path.is_absolute() {
        return Err(INVALID);
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::DeviceNS(_)))
        {
            return Err(INVALID);
        }
    }
    let file = options.open(path).map_err(|_| INVALID)?;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_DISK, GetFileType};
        // SAFETY: the handle is owned by file and remains open during the call.
        if unsafe { GetFileType(file.as_raw_handle().cast()) } != FILE_TYPE_DISK {
            return Err(INVALID);
        }
    }
    if !file
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= LIMIT)
    {
        return Err(INVALID);
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| INVALID)?;
    if bytes.len() as u64 > LIMIT {
        return Err(INVALID);
    }
    let mut certs = Vec::new();
    for item in parse_pem(&bytes) {
        let Ok(PemItem::Certificate(cert)) = item else {
            return Err(INVALID);
        };
        certs.push(cert.to_owned());
    }
    if certs.is_empty() {
        return Err(INVALID);
    }
    Ok(TlsConfig::builder().root_certs(certs.into()).build())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_actual_regular_ca_bundle_and_rejects_directories() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tls/test-ca.pem");
        assert!(trust_bundle(&fixture).is_ok());
        assert!(trust_bundle(fixture.parent().unwrap()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn legitimate_ca_symlink_works_but_fifo_never_blocks() {
        use std::os::unix::{ffi::OsStrExt, fs::symlink};
        let dir = std::env::temp_dir().join(format!(
            "neon-tls-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let link = dir.join("ca.pem");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tls/test-ca.pem");
        symlink(fixture, &link).unwrap();
        assert!(trust_bundle(&link).is_ok());
        std::fs::remove_file(&link).unwrap();
        let fifo = dir.join("pipe");
        let raw = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: raw is a valid C path, and this test owns the directory.
        assert_eq!(unsafe { libc::mkfifo(raw.as_ptr(), 0o600) }, 0);
        symlink(&fifo, &link).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || tx.send(trust_bundle(&link).is_err()).unwrap());
        assert!(
            rx.recv_timeout(std::time::Duration::from_secs(1))
                .expect("CA FIFO blocked")
        );
        worker.join().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
}
