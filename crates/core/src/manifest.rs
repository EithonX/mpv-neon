use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::config::HardwareTier;

#[derive(Debug, Error)]
pub enum ManifestError {
    #[error("failed to parse manifest.json: {0}")]
    Parse(#[from] serde_json::Error),
    #[error("unsupported manifest schema_version {0}, expected 1")]
    UnsupportedSchema(u32),
    #[error("invalid manifest: {0}")]
    Invalid(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AssetKind {
    Shader,
    Script,
    Font,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ManifestTier {
    Purist,
    Lite,
    Balanced,
    High,
    #[serde(other)]
    Unknown,
}

impl From<HardwareTier> for ManifestTier {
    fn from(tier: HardwareTier) -> Self {
        match tier {
            HardwareTier::Purist => Self::Purist,
            HardwareTier::Lite => Self::Lite,
            HardwareTier::Balanced => Self::Balanced,
            HardwareTier::High => Self::High,
        }
    }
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
    pub tiers: Vec<ManifestTier>,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedBinary {
    pub version: String,
    pub url: String,
    pub sha256: String,
}

impl PinnedBinary {
    fn validate(&self, label: &str) -> Result<(), ManifestError> {
        let sha_valid =
            self.sha256.len() == 64 && self.sha256.bytes().all(|b| b.is_ascii_hexdigit());
        if self.version.trim().is_empty()
            || !valid_https_url(&self.url)
            || self.url.contains("/releases/latest/")
            || !self.url.contains(&self.version)
            || !sha_valid
        {
            return Err(ManifestError::Invalid(format!(
                "pinned binary '{label}' needs a versioned https url and a 64 hex sha256"
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WinBuildSource {
    pub primary_repo: String,
    pub fallback_repo: String,
    pub v3_pattern: String,
    pub baseline_pattern: String,
    #[serde(default)]
    pub v3: Option<PinnedBinary>,
    #[serde(default)]
    pub baseline: Option<PinnedBinary>,
    #[serde(default)]
    pub fallback_v3: Option<PinnedBinary>,
    #[serde(default)]
    pub fallback_baseline: Option<PinnedBinary>,
}

impl WinBuildSource {
    pub fn pins(&self, avx2: bool) -> Vec<&PinnedBinary> {
        let (primary, fallback) = if avx2 {
            (&self.v3, &self.fallback_v3)
        } else {
            (&self.baseline, &self.fallback_baseline)
        };
        [primary, fallback].into_iter().flatten().collect()
    }

    fn validate(&self, label: &str) -> Result<(), ManifestError> {
        for (slot, pin) in [
            ("v3", &self.v3),
            ("baseline", &self.baseline),
            ("fallback_v3", &self.fallback_v3),
            ("fallback_baseline", &self.fallback_baseline),
        ] {
            if let Some(pin) = pin {
                pin.validate(&format!("{label}.{slot}"))?;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpstreamBinaries {
    pub mpv_windows: WinBuildSource,
    pub ffmpeg_windows: WinBuildSource,
    #[serde(default)]
    pub ytdlp_windows: Option<PinnedBinary>,
    #[serde(default)]
    pub deno_windows: Option<PinnedBinary>,
}

impl UpstreamBinaries {
    pub fn windows_pins(&self, name: &str, avx2: bool) -> Vec<&PinnedBinary> {
        match name {
            "mpv.exe" => self.mpv_windows.pins(avx2),
            "ffmpeg.exe" => self.ffmpeg_windows.pins(avx2),
            "yt-dlp.exe" => self.ytdlp_windows.iter().collect(),
            "deno.exe" => self.deno_windows.iter().collect(),
            _ => Vec::new(),
        }
    }

    fn validate(&self) -> Result<(), ManifestError> {
        self.mpv_windows.validate("mpv_windows")?;
        self.ffmpeg_windows.validate("ffmpeg_windows")?;
        if let Some(pin) = &self.ytdlp_windows {
            pin.validate("ytdlp_windows")?;
        }
        if let Some(pin) = &self.deno_windows {
            pin.validate("deno_windows")?;
        }
        Ok(())
    }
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
        let manifest: Self = serde_json::from_str(s)?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub(crate) fn validate(&self) -> Result<(), ManifestError> {
        if self.schema_version != 1 {
            return Err(ManifestError::UnsupportedSchema(self.schema_version));
        }
        if let Some(bins) = &self.upstream_binaries {
            bins.validate()?;
        }
        let mut ids = HashSet::new();
        let mut dests = HashSet::new();
        for asset in &self.assets {
            if asset.id.trim().is_empty() || !ids.insert(asset.id.as_str()) {
                return Err(ManifestError::Invalid(format!(
                    "duplicate or empty asset id '{}'",
                    asset.id
                )));
            }
            if !dests.insert(asset.dest.to_ascii_lowercase()) {
                return Err(ManifestError::Invalid(format!(
                    "duplicate asset dest '{}'",
                    asset.dest
                )));
            }
            if !valid_https_url(&asset.url) {
                return Err(ManifestError::Invalid(format!(
                    "asset '{}' url must be https",
                    asset.id
                )));
            }
            if !valid_relative_path(&asset.dest) {
                return Err(ManifestError::Invalid(format!(
                    "asset '{}' dest must be a relative path without traversal",
                    asset.id
                )));
            }
            if let Some(member) = &asset.archive_member
                && !valid_relative_path(member)
            {
                return Err(ManifestError::Invalid(format!(
                    "asset '{}' archive_member must be a relative path without traversal",
                    asset.id
                )));
            }
            let sha_valid =
                asset.sha256.len() == 64 && asset.sha256.bytes().all(|b| b.is_ascii_hexdigit());
            if asset.kind != AssetKind::Unknown && !sha_valid {
                return Err(ManifestError::Invalid(format!(
                    "asset '{}' sha256 must be 64 hex characters",
                    asset.id
                )));
            }
            if asset.kind == AssetKind::Unknown && !asset.sha256.is_empty() && !sha_valid {
                return Err(ManifestError::Invalid(format!(
                    "asset '{}' sha256 must be 64 hex characters",
                    asset.id
                )));
            }
        }
        Ok(())
    }

    pub fn assets_for_tier(&self, tier: HardwareTier) -> Vec<&ManifestAsset> {
        let lookup = match tier {
            HardwareTier::Purist => ManifestTier::Lite,
            other => ManifestTier::from(other),
        };
        self.assets
            .iter()
            .filter(|a| a.kind != AssetKind::Unknown && a.tiers.contains(&lookup))
            .collect()
    }

    pub fn distribution_assets(&self) -> Vec<&ManifestAsset> {
        self.assets
            .iter()
            .filter(|asset| {
                asset.kind != AssetKind::Unknown
                    && asset.tiers.iter().any(|tier| {
                        matches!(
                            tier,
                            ManifestTier::Purist
                                | ManifestTier::Lite
                                | ManifestTier::Balanced
                                | ManifestTier::High
                        )
                    })
            })
            .collect()
    }
}

fn valid_https_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    if rest.is_empty()
        || rest
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !authority.is_empty() && !authority.contains('@')
}

fn valid_relative_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('\\')
        && !path.contains(':')
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_manifest_parses_and_filters_by_tier() {
        let raw = include_str!("../../../manifest.json");
        let manifest = Manifest::from_json_str(raw).expect("valid manifest.json");
        assert_eq!(manifest.schema_version, 1);
        let bins = manifest.upstream_binaries.as_ref().expect("upstream pins");
        for name in ["mpv.exe", "ffmpeg.exe", "yt-dlp.exe", "deno.exe"] {
            for avx2 in [true, false] {
                let pins = bins.windows_pins(name, avx2);
                assert!(!pins.is_empty(), "{name} avx2={avx2} must be pinned");
                assert!(pins.iter().all(|pin| !pin.url.contains("/latest/")));
            }
        }
        assert_eq!(bins.windows_pins("mpv.exe", true).len(), 2);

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

    #[test]
    fn forward_compatible_with_unknown_asset_kind_and_tier() {
        let raw = r#"{
            "schema_version": 1,
            "assets": [
                {
                    "id": "future_asset",
                    "kind": "lut",
                    "repo": "EithonX/mpv-neon",
                    "version": "v2.0.0",
                    "url": "https://example.com/a.cube",
                    "dest": "luts/a.cube",
                    "tiers": ["ultra", "high"]
                },
                {
                    "id": "known_shader",
                    "kind": "shader",
                    "repo": "EithonX/mpv-neon",
                    "version": "v1.0.0",
                    "url": "https://example.com/s.glsl",
                    "dest": "shaders/s.glsl",
                    "tiers": ["ultra", "high"],
                    "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                }
            ]
        }"#;
        let manifest = Manifest::from_json_str(raw).expect("parses unknown enum variants");
        let high = manifest.assets_for_tier(HardwareTier::High);
        assert_eq!(high.len(), 1);
        assert_eq!(high[0].id, "known_shader");
    }

    #[test]
    fn rejects_unpinned_or_malformed_runtime_pins() {
        let pin =
            |url: &str, sha: &str| serde_json::json!({"version": "v1", "url": url, "sha256": sha});
        let sha = "a".repeat(64);
        for bad in [
            pin("https://example.com/releases/latest/download/x.exe", &sha),
            pin("http://example.com/releases/download/v1/x.exe", &sha),
            pin("https://example.com/releases/download/v1/x.exe", "abc"),
            pin("https://example.com/releases/download/v2/x.exe", &sha),
        ] {
            let raw = serde_json::json!({
                "schema_version": 1,
                "upstream_binaries": {
                    "mpv_windows": {"primary_repo": "a/b", "fallback_repo": "c/d",
                        "v3_pattern": "mpv-x86_64-v3-", "baseline_pattern": "mpv-x86_64-"},
                    "ffmpeg_windows": {"primary_repo": "a/b", "fallback_repo": "c/d",
                        "v3_pattern": "ffmpeg-x86_64-v3-", "baseline_pattern": "ffmpeg-x86_64-"},
                    "ytdlp_windows": bad
                },
                "assets": []
            })
            .to_string();
            assert!(Manifest::from_json_str(&raw).is_err());
        }
        let legacy = serde_json::json!({
            "schema_version": 1,
            "upstream_binaries": {
                "mpv_windows": {"primary_repo": "a/b", "fallback_repo": "c/d",
                    "v3_pattern": "mpv-x86_64-v3-", "baseline_pattern": "mpv-x86_64-"},
                "ffmpeg_windows": {"primary_repo": "a/b", "fallback_repo": "c/d",
                    "v3_pattern": "ffmpeg-x86_64-v3-", "baseline_pattern": "ffmpeg-x86_64-"},
                "ytdlp_windows_url": "https://example.com/releases/latest/download/yt-dlp.exe"
            },
            "assets": []
        })
        .to_string();
        let manifest = Manifest::from_json_str(&legacy).expect("legacy manifest still parses");
        let bins = manifest.upstream_binaries.expect("bins");
        assert!(bins.windows_pins("yt-dlp.exe", true).is_empty());
        assert!(bins.windows_pins("mpv.exe", true).is_empty());
    }

    fn manifest_with(asset: &serde_json::Value) -> String {
        serde_json::json!({"schema_version": 1, "assets": [asset]}).to_string()
    }

    fn valid_asset() -> serde_json::Value {
        serde_json::json!({
            "id": "shader_a",
            "kind": "shader",
            "repo": "example/repo",
            "version": "v1.0.0",
            "url": "https://example.com/s.glsl",
            "dest": "shaders/s.glsl",
            "tiers": ["high"],
            "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        })
    }

    #[test]
    fn rejects_invalid_manifests() {
        assert!(Manifest::from_json_str(&manifest_with(&valid_asset())).is_ok());

        let schema = serde_json::json!({"schema_version": 2, "assets": []}).to_string();
        assert!(matches!(
            Manifest::from_json_str(&schema),
            Err(ManifestError::UnsupportedSchema(2))
        ));

        for (field, value) in [
            ("sha256", serde_json::json!("abc")),
            (
                "sha256",
                serde_json::json!(
                    "gggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggg"
                ),
            ),
            ("sha256", serde_json::json!("")),
            ("url", serde_json::json!("http://example.com/s.glsl")),
            ("url", serde_json::json!("https://")),
            ("dest", serde_json::json!("../s.glsl")),
            ("dest", serde_json::json!("shaders/../../s.glsl")),
            ("dest", serde_json::json!("/shaders/s.glsl")),
            ("dest", serde_json::json!("C:/shaders/s.glsl")),
            ("dest", serde_json::json!("shaders\\s.glsl")),
            ("archive_member", serde_json::json!("../s.glsl")),
        ] {
            let mut asset = valid_asset();
            asset[field] = value;
            assert!(
                Manifest::from_json_str(&manifest_with(&asset)).is_err(),
                "field {field} must be rejected"
            );
        }

        let dup_id = serde_json::json!({
            "schema_version": 1,
            "assets": [valid_asset(), {
                "id": "shader_a",
                "kind": "shader",
                "repo": "example/repo",
                "version": "v1.0.0",
                "url": "https://example.com/t.glsl",
                "dest": "shaders/t.glsl",
                "tiers": ["high"],
                "sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
            }]
        })
        .to_string();
        assert!(Manifest::from_json_str(&dup_id).is_err());

        let mut second = valid_asset();
        second["id"] = serde_json::json!("shader_b");
        second["dest"] = serde_json::json!("Shaders/S.glsl");
        let dup_dest =
            serde_json::json!({"schema_version": 1, "assets": [valid_asset(), second]}).to_string();
        assert!(Manifest::from_json_str(&dup_dest).is_err());
    }

    #[test]
    fn generated_manifests_round_trip_json() {
        let mut state = 0x27d4_eb2f_1656_67c5u64;
        let mut next = move || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as usize
        };
        for _ in 0..64 {
            let count = 1 + next() % 8;
            let assets: Vec<_> = (0..count)
                .map(|i| {
                    let mut asset = valid_asset();
                    asset["id"] = serde_json::json!(format!("asset_{i}_{}", next() % 1000));
                    asset["dest"] = serde_json::json!(format!("shaders/s{i}.glsl"));
                    asset
                })
                .collect();
            let text = serde_json::json!({"schema_version": 1, "assets": assets}).to_string();
            let parsed = Manifest::from_json_str(&text).expect("parse generated");
            let reserialized = serde_json::to_string(&parsed).expect("serialize parsed");
            let reparsed = Manifest::from_json_str(&reserialized).expect("reparse");
            assert_eq!(parsed, reparsed);
        }
    }
}
