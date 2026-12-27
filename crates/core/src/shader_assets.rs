use crate::manifest::{AssetKind, Manifest};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;

pub const MAX_SHADER_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShaderStatus {
    Verified,
    Missing,
    Modified,
    Unavailable,
}

#[derive(Debug, Default, Clone)]
pub struct ShaderPins(BTreeMap<String, String>);

impl ShaderPins {
    pub fn embedded() -> Self {
        Manifest::from_json_str(include_str!("../../../manifest.json"))
            .map(|manifest| Self::from_manifest(&manifest))
            .unwrap_or_default()
    }

    pub fn from_manifest(manifest: &Manifest) -> Self {
        Self(
            manifest
                .assets
                .iter()
                .filter(|asset| asset.kind == AssetKind::Shader && asset.archive_member.is_none())
                .map(|asset| (format!("~~/{}", asset.dest), asset.sha256.clone()))
                .collect(),
        )
    }

    pub fn verify(&self, asset: &str, reader: impl Read) -> ShaderStatus {
        let Some(expected) = self.0.get(asset) else {
            return ShaderStatus::Unavailable;
        };
        let mut bytes = Vec::new();
        if reader
            .take(MAX_SHADER_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.len() as u64 > MAX_SHADER_BYTES
            || bytes.is_empty()
        {
            return ShaderStatus::Unavailable;
        }
        if hex::encode(Sha256::digest(&bytes)).eq_ignore_ascii_case(expected) {
            ShaderStatus::Verified
        } else {
            ShaderStatus::Modified
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::HardwareTier;
    use crate::workload::WorkloadMode;

    #[test]
    fn all_benchmark_chains_have_raw_hash_pins() {
        let pins = ShaderPins::embedded();
        for mode in [
            WorkloadMode::Standard,
            WorkloadMode::StandardChroma,
            WorkloadMode::Native1080p,
            WorkloadMode::AnimeUpscale1080p,
            WorkloadMode::CinemaUpscale1080p,
            WorkloadMode::Downscale4k,
            WorkloadMode::AnimeUpscale720p,
            WorkloadMode::CinemaUpscale720p,
            WorkloadMode::ChromaUpscale720p,
            WorkloadMode::SdAnimeUpscale,
        ] {
            for tier in [HardwareTier::Balanced, HardwareTier::High] {
                for name in mode.shader_chain(tier) {
                    assert_eq!(
                        pins.verify(&format!("~~/shaders/{name}"), &b"wrong payload"[..]),
                        ShaderStatus::Modified,
                        "{mode:?} {tier:?} {name}"
                    );
                }
            }
        }
    }

    #[test]
    fn exact_hash_and_size_bound_are_required() {
        let mut pins = ShaderPins::default();
        let name = "~~/shaders/test.glsl";
        pins.0
            .insert(name.into(), hex::encode(Sha256::digest(b"fixture")));
        assert_eq!(pins.verify(name, &b"fixture"[..]), ShaderStatus::Verified);
        assert_eq!(pins.verify(name, &b"changed"[..]), ShaderStatus::Modified);
        assert_eq!(pins.verify(name, &b""[..]), ShaderStatus::Unavailable);
        assert_eq!(
            pins.verify(name, std::io::repeat(0)),
            ShaderStatus::Unavailable
        );
        assert_eq!(
            pins.verify("~~/shaders/custom.glsl", &b"fixture"[..]),
            ShaderStatus::Unavailable
        );
    }
}
