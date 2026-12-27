use crate::config::HardwareTier;
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const SHADER_FINGERPRINT_FILES: &[&str] = &[
    "ArtCNN_C4F16.glsl",
    "ArtCNN_C4F32.glsl",
    "CfL_Prediction_Lite.glsl",
    "CfL_Prediction.glsl",
];

#[derive(Default)]
pub struct Calibration {
    pub workload: Option<Workload>,
    pub tier: Option<HardwareTier>,
}

impl Calibration {
    pub fn load(dir: &Path) -> Self {
        if let Some(workload) = Workload::load(dir) {
            let tier = Some(workload.cinema);
            Self {
                workload: Some(workload),
                tier,
            }
        } else {
            Self::legacy(dir)
        }
    }

    pub fn legacy(dir: &Path) -> Self {
        let path = dir.join("neon-calibration.json");
        let tier = std::fs::symlink_metadata(&path)
            .ok()
            .filter(|meta| meta.is_file() && meta.len() < 256)
            .and_then(|_| serde_json::from_slice(&std::fs::read(path).ok()?).ok());
        Self {
            workload: None,
            tier,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    #[serde(default = "standard_source")]
    pub source: [u64; 2],
    pub cinema: HardwareTier,
    pub fast: HardwareTier,
    #[serde(default)]
    pub cinema_tight: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast_qualified: Option<bool>,
    pub width: u32,
    pub height: u32,
    pub api: String,
    pub shaders: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
}

fn standard_source() -> [u64; 2] {
    [1280, 720]
}

impl Workload {
    pub fn fingerprint(dir: &Path) -> Option<String> {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        for name in SHADER_FINGERPRINT_FILES {
            let path = dir.join("shaders").join(name);
            hash.update(name.as_bytes());
            match std::fs::symlink_metadata(&path) {
                Ok(m) if m.is_file() && m.len() <= 4 * 1024 * 1024 => {
                    hash.update(m.len().to_le_bytes());
                    hash.update(std::fs::read(path).ok()?);
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => hash.update([0]),
                _ => return None,
            }
        }
        Some(hex::encode(hash.finalize()))
    }

    pub fn load(dir: &Path) -> Option<Self> {
        Self::load_record(dir, "neon-calibration.json")
    }
    pub fn load_battery(dir: &Path) -> Option<Self> {
        Self::load_record(dir, "neon-battery.json")
    }
    fn load_record(dir: &Path, name: &str) -> Option<Self> {
        let path = dir.join(name);
        let meta = std::fs::symlink_metadata(&path).ok()?;
        if !meta.is_file() || meta.len() > 1024 {
            return None;
        }
        let data: Self = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        (matches!(data.source, [1280, 720] | [854, 480])
            && u64::from(data.width) > data.source[0] * 13 / 10
            && u64::from(data.height) > data.source[1] * 13 / 10
            && data.width <= 32768
            && data.height <= 32768
            && data.fast <= data.cinema
            && (!data.cinema_tight || data.cinema == HardwareTier::Balanced)
            && (data.fast_qualified != Some(false) || data.fast == HardwareTier::Lite)
            && data.shaders == Self::fingerprint(dir)?
            && matches!(data.api.as_str(), "vulkan" | "d3d11" | "opengl"))
        .then_some(data)
    }

    pub fn matches_device(&self, gpu: Option<&str>, driver: Option<&str>) -> bool {
        if let Some(expected) = self.gpu.as_deref()
            && gpu.is_some_and(|actual| !actual.eq_ignore_ascii_case(expected))
        {
            return false;
        }
        if let Some(expected) = self.driver.as_deref()
            && driver.is_some_and(|actual| !actual.eq_ignore_ascii_case(expected))
        {
            return false;
        }
        true
    }

    pub fn benchmarked_shader(tier: HardwareTier, shader: &str) -> bool {
        let name = shader.rsplit('/').next().unwrap_or(shader);
        matches!(
            (tier, name),
            (
                HardwareTier::Balanced,
                "CfL_Prediction_Lite.glsl" | "ArtCNN_C4F16.glsl"
            ) | (
                HardwareTier::High,
                "CfL_Prediction.glsl" | "ArtCNN_C4F32.glsl"
            )
        )
    }

    pub fn limit(
        &self,
        input: [u32; 2],
        output: [u32; 2],
        hz: f64,
        api: &str,
    ) -> Option<HardwareTier> {
        if self.api != api
            || input.contains(&0)
            || output.contains(&0)
            || !(1.0..=240.0).contains(&hz)
        {
            return None;
        }
        if u64::from(input[0]) > self.source[0]
            || u64::from(input[1]) > self.source[1]
            || output[0] > self.width
            || output[1] > self.height
        {
            return None;
        }
        let cinema_limit = if self.cinema_tight { 24.05 } else { 25.0 };
        if hz <= cinema_limit {
            Some(self.cinema)
        } else if hz <= 60.05
            && self
                .fast_qualified
                .unwrap_or(self.fast > HardwareTier::Lite)
        {
            Some(self.fast)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use HardwareTier::*;
    #[test]
    fn uses_active_picture_and_rate_and_rejects_wrong_backend() {
        let w = Workload {
            source: [1280, 720],
            cinema: High,
            fast: Balanced,
            cinema_tight: false,
            fast_qualified: Some(true),
            width: 1920,
            height: 1080,
            api: "vulkan".into(),
            shaders: String::new(),
            gpu: None,
            driver: None,
        };
        let measure = |output, hz| w.limit([1280, 720], output, hz, "vulkan");
        assert_eq!(measure([1920, 1080], 23.976), Some(High));
        assert_eq!(measure([1920, 1080], 24. * 1.35), Some(Balanced));
        assert_eq!(measure([1920, 1080], 59.94), Some(Balanced));
        assert_eq!(measure([3840, 2160], 24.), None);
        assert_eq!(w.limit([1080, 1920], [1080, 1920], 12., "vulkan"), None);
        assert_eq!(w.limit([1920, 1080], [1920, 1080], 24., "vulkan"), None);
        assert_eq!(w.limit([3840, 2160], [1920, 1080], 24., "vulkan"), None);
        assert_eq!(w.limit([1280, 720], [1920, 1080], 61., "vulkan"), None);
        assert_eq!(
            w.limit([854, 480], [1280, 720], 60., "vulkan"),
            Some(Balanced)
        );
        assert_eq!(measure([0, 1080], 60.), None);
        assert_eq!(w.limit([1280, 720], [1920, 1080], 24., "opengl"), None);
    }

    #[test]
    fn tight_cinema_is_not_extrapolated_and_unqualified_fast_is_a_safety_cap() {
        let w = Workload {
            source: [1280, 720],
            cinema: Balanced,
            fast: Lite,
            cinema_tight: true,
            fast_qualified: Some(false),
            width: 1920,
            height: 1080,
            api: "vulkan".into(),
            shaders: String::new(),
            gpu: None,
            driver: None,
        };
        let measure = |hz| w.limit([1280, 720], [1920, 1080], hz, "vulkan");
        assert_eq!(measure(23.976), Some(Balanced));
        assert_eq!(measure(24.), Some(Balanced));
        assert_eq!(measure(25.), None);
        assert_eq!(measure(60.), None);
        let w = Workload {
            fast_qualified: Some(true),
            ..w
        };
        assert_eq!(
            w.limit([1280, 720], [1920, 1080], 25., "vulkan"),
            Some(Lite)
        );
    }

    #[test]
    fn u13_matches_device_flags_gpu_or_driver_change_and_reuses_same_device() {
        let w = Workload {
            source: [1280, 720],
            cinema: High,
            fast: Balanced,
            cinema_tight: false,
            fast_qualified: Some(true),
            width: 1920,
            height: 1080,
            api: "d3d11".into(),
            shaders: String::new(),
            gpu: Some("Intel(R) Iris(R) Xe Graphics".into()),
            driver: Some("32.0.101.7092".into()),
        };
        assert!(w.matches_device(Some("Intel(R) Iris(R) Xe Graphics"), Some("32.0.101.7092")));
        assert!(w.matches_device(Some("intel(r) iris(r) xe graphics"), None));
        assert!(!w.matches_device(Some("Intel(R) Iris(R) Xe Graphics"), Some("32.0.101.7100")));
        assert!(!w.matches_device(Some("NVIDIA GeForce RTX 4060"), Some("32.0.101.7092")));
    }
}
