use neon_core::shader_assets::{ShaderPins, ShaderStatus};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::SystemTime;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Stamp {
    Missing,
    Unavailable,
    File {
        len: u64,
        modified: Option<SystemTime>,
    },
}

fn stamp(path: &Path) -> Stamp {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Stamp::File {
            len: meta.len(),
            modified: meta.modified().ok(),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Stamp::Missing,
        _ => Stamp::Unavailable,
    }
}

pub struct ShaderInventory {
    pins: ShaderPins,
    cache: RefCell<BTreeMap<String, (Stamp, ShaderStatus)>>,
}

impl Default for ShaderInventory {
    fn default() -> Self {
        Self::new(ShaderPins::embedded())
    }
}

impl ShaderInventory {
    pub fn new(pins: ShaderPins) -> Self {
        Self {
            pins,
            cache: RefCell::new(BTreeMap::new()),
        }
    }

    pub fn clear(&self) {
        self.cache.borrow_mut().clear();
    }

    pub fn changed(&self, dir: Option<&Path>) -> bool {
        let Some(dir) = dir else { return false };
        let mut changed = false;
        self.cache.borrow_mut().retain(|asset, (previous, _)| {
            let unchanged =
                &stamp(&crate::quality_ctrl::resolve_shader_path(dir, asset)) == previous;
            changed |= !unchanged;
            unchanged
        });
        changed
    }

    pub fn status(&self, dir: Option<&Path>, asset: &str) -> ShaderStatus {
        let Some(dir) = dir else {
            return ShaderStatus::Unavailable;
        };
        let path = crate::quality_ctrl::resolve_shader_path(dir, asset);
        let current = stamp(&path);
        if let Some((previous, status)) = self.cache.borrow().get(asset)
            && *previous == current
        {
            return *status;
        }
        let status = match current {
            Stamp::Missing => ShaderStatus::Missing,
            Stamp::File { .. } => match crate::state_io::open_read(&path) {
                Ok(file) => self.pins.verify(asset, file),
                Err(_) => ShaderStatus::Unavailable,
            },
            Stamp::Unavailable => ShaderStatus::Unavailable,
        };
        let status = if stamp(&path) == current {
            status
        } else {
            ShaderStatus::Unavailable
        };
        self.cache
            .borrow_mut()
            .insert(asset.into(), (current, status));
        status
    }
}
