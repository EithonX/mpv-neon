use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::config::HardwareTier;

#[derive(Debug, Error)]
pub enum ManifestError {
    #[error("failed to parse manifest.json: {0}")]
    Parse(#[from] serde_json::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AssetKind {
    Shader,
    Script,
    Font,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestAsset {
    pub id: String,
    pub kind: AssetKind,
    pub repo: String,
    pub version: String,
    pub url: String,
    #[serde(default)]
    pub archive_member: Option<String>,
    pub dest: String,
    pub tiers: Vec<HardwareTier>,
    #[serde(default)]
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub schema_version: u32,
    pub assets: Vec<ManifestAsset>,
}

impl Manifest {
    pub fn from_json_str(s: &str) -> Result<Self, ManifestError> {
        Ok(serde_json::from_str(s)?)
    }

    pub fn assets_for_tier(&self, tier: HardwareTier) -> Vec<&ManifestAsset> {
        let lookup = match tier {
            HardwareTier::Purist => HardwareTier::Lite,
            other => other,
        };
        self.assets
            .iter()
            .filter(|a| a.tiers.contains(&lookup))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_manifest_parses_and_filters_by_tier() {
        let raw = include_str!("../../../manifest.json");
        let manifest = Manifest::from_json_str(raw).expect("valid manifest.json");
        assert_eq!(manifest.schema_version, 1);

        let lite = manifest.assets_for_tier(HardwareTier::Lite);
        assert!(lite.iter().all(|a| a.kind != AssetKind::Shader));

        let high = manifest.assets_for_tier(HardwareTier::High);
        assert!(high.iter().any(|a| a.id == "artcnn_c4f32"));
        assert!(high.iter().any(|a| a.id == "ssim_downscaler"));
    }
}
