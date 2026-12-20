use crate::config::HardwareTier;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub cinema: HardwareTier,
    pub fast: HardwareTier,
    pub width: u32,
    pub height: u32,
    pub api: String,
}

impl Workload {
    pub fn load(dir: &Path) -> Option<Self> {
        let path = dir.join("neon-calibration.json");
        let meta = std::fs::symlink_metadata(&path).ok()?;
        if !meta.is_file() || meta.len() > 1024 {
            return None;
        }
        let data: Self = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        (data.width > 1664
            && data.height > 936
            && data.fast <= data.cinema
            && matches!(data.api.as_str(), "vulkan" | "d3d11" | "opengl"))
        .then_some(data)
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
        let pixels = |[w, h]: [u32; 2]| f64::from(w) * f64::from(h);
        let load = hz
            * (pixels(input) / (1280. * 720.))
                .max(pixels(output) / pixels([self.width, self.height]))
                .max(1.);
        Some(if load <= 25.0 {
            self.cinema
        } else if load <= 60.05 {
            self.fast
        } else {
            HardwareTier::Lite
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use HardwareTier::*;
    #[test]
    fn uses_active_picture_and_rate_and_rejects_wrong_backend() {
        let w = Workload {
            cinema: High,
            fast: Balanced,
            width: 1920,
            height: 1080,
            api: "vulkan".into(),
        };
        let measure = |output, hz| w.limit([1280, 720], output, hz, "vulkan");
        assert_eq!(measure([1920, 1080], 23.976), Some(High));
        assert_eq!(measure([1920, 1080], 24. * 1.35), Some(Balanced));
        assert_eq!(measure([1920, 1080], 59.94), Some(Balanced));
        assert_eq!(measure([3840, 2160], 24.), Some(Lite));
        assert_eq!(measure([0, 1080], 60.), None);
        assert_eq!(w.limit([1280, 720], [1920, 1080], 24., "opengl"), None);
    }
}
