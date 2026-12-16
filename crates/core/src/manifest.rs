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
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WinBuildSource {
    pub primary_repo: String,
    pub fallback_repo: String,
    pub v3_pattern: String,
    pub baseline_pattern: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpstreamBinaries {
    pub mpv_windows: WinBuildSource,
    pub ffmpeg_windows: WinBuildSource,
    pub ytdlp_windows_url: String,
    pub deno_latest_url: String,
    pub deno_zip_template: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub schema_version: u32,
    #[serde(default)]
    pub upstream_binaries: Option<UpstreamBinaries>,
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
        assert!(manifest.upstream_binaries.is_some());

        let lite = manifest.assets_for_tier(HardwareTier::Lite);
        assert!(lite.iter().all(|a| a.kind != AssetKind::Shader));

        let high = manifest.assets_for_tier(HardwareTier::High);
        let artcnn = high
            .iter()
            .find(|a| a.id == "artcnn_c4f32")
            .expect("artcnn_c4f32");
        assert!(
            artcnn
                .url
                .contains(&format!("/releases/download/{}/", artcnn.version))
        );
        assert!(!artcnn.sha256.is_empty());
        assert!(high.iter().any(|a| a.id == "ssim_downscaler"));
    }
}
