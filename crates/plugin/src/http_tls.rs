use std::io::Read;
use std::path::Path;

pub fn trust_bundle(path: &Path) -> Result<ureq::tls::TlsConfig, &'static str> {
    use ureq::tls::{PemItem, TlsConfig, parse_pem};
    const LIMIT: u64 = 2 * 1024 * 1024;
    const INVALID: &str = "Invalid CA bundle";
    if !path.is_absolute()
        || !std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= LIMIT)
    {
        return Err(INVALID);
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(|_| INVALID)?
        .take(LIMIT + 1)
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
