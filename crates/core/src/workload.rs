use crate::config::HardwareTier;
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const SHADER_FINGERPRINT_FILES: &[&str] = &[
    "ArtCNN_C4F16.glsl",
    "ArtCNN_C4F32.glsl",
    "CfL_Prediction_Lite.glsl",
    "CfL_Prediction.glsl",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SampleDepth {
    #[default]
    Eight,
    Ten,
}

impl SampleDepth {
    pub fn renderer_formats(self) -> &'static [&'static str] {
        match self {
            Self::Eight => &["yuv420p", "nv12"],
            Self::Ten => &["yuv420p10", "yuv420p10le", "p010", "p010le"],
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Eight => "8-bit SDR",
            Self::Ten => "10-bit SDR",
        }
    }
}

fn eight_bit(depth: &SampleDepth) -> bool {
    *depth == SampleDepth::Eight
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkloadMode {
    #[default]
    Standard,
    StandardChroma,
    Native1080p,
    AnimeUpscale1080p,
    CinemaUpscale1080p,
    Downscale4k,
    AnimeUpscale720p,
    CinemaUpscale720p,
    ChromaUpscale720p,
    SdAnimeUpscale,
}

impl WorkloadMode {
    pub fn is_base(self) -> bool {
        matches!(self, Self::Standard | Self::StandardChroma)
    }

    pub fn uses_expensive_shaders(self) -> bool {
        matches!(
            self,
            Self::AnimeUpscale720p
                | Self::AnimeUpscale1080p
                | Self::SdAnimeUpscale
                | Self::CinemaUpscale720p
                | Self::CinemaUpscale1080p
                | Self::Downscale4k
        )
    }

    pub fn source(self) -> [u64; 2] {
        match self {
            Self::Standard
            | Self::StandardChroma
            | Self::AnimeUpscale720p
            | Self::CinemaUpscale720p
            | Self::ChromaUpscale720p => [1280, 720],
            Self::SdAnimeUpscale => [854, 480],
            Self::Native1080p | Self::AnimeUpscale1080p | Self::CinemaUpscale1080p => [1920, 1080],
            Self::Downscale4k => [3840, 2160],
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Standard => "Legacy standard anime upscale",
            Self::StandardChroma => "Standard chroma",
            Self::Native1080p => "1080p native",
            Self::AnimeUpscale1080p => "1080p anime upscale",
            Self::CinemaUpscale1080p => "1080p cinema upscale",
            Self::Downscale4k => "4K downscale",
            Self::AnimeUpscale720p => "720p anime upscale",
            Self::CinemaUpscale720p => "720p cinema upscale",
            Self::ChromaUpscale720p => "720p chroma only",
            Self::SdAnimeUpscale => "SD anime upscale",
        }
    }

    pub fn allows_subset(self) -> bool {
        matches!(
            self,
            Self::Standard
                | Self::StandardChroma
                | Self::ChromaUpscale720p
                | Self::SdAnimeUpscale
                | Self::Native1080p
        )
    }

    pub fn bounds_smaller(self) -> bool {
        matches!(
            self,
            Self::Standard | Self::StandardChroma | Self::ChromaUpscale720p | Self::SdAnimeUpscale
        )
    }

    pub fn geometry_matches(self, source: [u64; 2], output: [u64; 2]) -> bool {
        if source.contains(&0)
            || output.contains(&0)
            || source.iter().chain(&output).any(|&n| n > 32768)
        {
            return false;
        }
        let upscale = (0..2).all(|i| output[i] * 10 > source[i] * 13);
        match self {
            Self::Standard | Self::StandardChroma => {
                matches!(source, [1280, 720] | [854, 480]) && upscale
            }
            Self::Native1080p => {
                source == self.source()
                    && (0..2).all(|i| {
                        output[i] * 100 >= source[i] * 96 && output[i] * 100 <= source[i] * 105
                    })
            }
            Self::AnimeUpscale1080p
            | Self::CinemaUpscale1080p
            | Self::AnimeUpscale720p
            | Self::CinemaUpscale720p
            | Self::ChromaUpscale720p
            | Self::SdAnimeUpscale => source == self.source() && upscale,
            Self::Downscale4k => {
                source == self.source()
                    && (0..2)
                        .all(|i| output[i] * 2 >= source[i] && output[i] * 105 < source[i] * 100)
            }
        }
    }

    pub fn shader_chain(self, tier: HardwareTier) -> &'static [&'static str] {
        match (self, tier) {
            (
                Self::Standard
                | Self::AnimeUpscale1080p
                | Self::AnimeUpscale720p
                | Self::SdAnimeUpscale,
                HardwareTier::Balanced,
            ) => &["CfL_Prediction_Lite.glsl", "ArtCNN_C4F16.glsl"],
            (
                Self::Standard
                | Self::AnimeUpscale1080p
                | Self::AnimeUpscale720p
                | Self::SdAnimeUpscale,
                HardwareTier::High,
            ) => &["CfL_Prediction.glsl", "ArtCNN_C4F32.glsl"],
            (_, HardwareTier::Balanced) => &["CfL_Prediction_Lite.glsl"],
            (
                Self::StandardChroma | Self::Native1080p | Self::ChromaUpscale720p,
                HardwareTier::High,
            ) => &["CfL_Prediction.glsl"],
            (Self::CinemaUpscale1080p | Self::CinemaUpscale720p, HardwareTier::High) => {
                &["CfL_Prediction.glsl", "FSRCNNX_x2_8-0-4-1.glsl"]
            }
            (Self::Downscale4k, HardwareTier::High) => {
                &["CfL_Prediction.glsl", "SSimDownscaler.glsl"]
            }
            (_, HardwareTier::Lite | HardwareTier::Purist) => &[],
        }
    }
}

#[derive(Debug, Default)]
pub struct Calibration {
    pub workload: Option<Workload>,
    pub tier: Option<HardwareTier>,
}

impl Calibration {
    pub fn load(dir: &Path) -> Self {
        Self::from_workload(dir, Workload::load(dir))
    }

    fn from_workload(dir: &Path, workload: Option<Workload>) -> Self {
        if let Some(workload) = workload {
            let tier = Some(workload.maximum_tier());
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

#[derive(Debug, Default)]
pub struct PowerCalibration {
    pub ac: Calibration,
    pub battery: Option<Workload>,
}

impl PowerCalibration {
    pub fn load(dir: &Path) -> Self {
        let mut fingerprints = Fingerprints::new(dir);
        Self {
            ac: Calibration::from_workload(
                dir,
                Workload::load_record(dir, "neon-calibration.json", &mut fingerprints),
            ),
            battery: Workload::load_record(dir, "neon-battery.json", &mut fingerprints),
        }
    }
}

struct Fingerprints<'a> {
    dir: &'a Path,
    payloads: std::collections::BTreeMap<&'static str, Option<Vec<u8>>>,
    hashes: std::collections::BTreeMap<WorkloadMode, Option<String>>,
}

impl<'a> Fingerprints<'a> {
    fn new(dir: &'a Path) -> Self {
        Self {
            dir,
            payloads: Default::default(),
            hashes: Default::default(),
        }
    }

    fn read_payload(dir: &Path, name: &str) -> Option<Vec<u8>> {
        let path = dir.join("shaders").join(name);
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() && meta.len() <= 4 * 1024 * 1024 => {
                use std::io::Read;
                let mut payload = meta.len().to_le_bytes().to_vec();
                std::fs::File::open(path)
                    .ok()?
                    .take(4 * 1024 * 1024 + 1)
                    .read_to_end(&mut payload)
                    .ok()?;
                (payload.len() as u64 == 8 + meta.len()).then_some(payload)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(vec![0]),
            _ => None,
        }
    }

    fn fingerprint(&mut self, mode: WorkloadMode) -> Option<String> {
        use sha2::{Digest, Sha256};
        if let Some(cached) = self.hashes.get(&mode) {
            return cached.clone();
        }
        let targeted: Vec<_> = mode
            .shader_chain(HardwareTier::Balanced)
            .iter()
            .chain(mode.shader_chain(HardwareTier::High))
            .copied()
            .collect();
        let mut hash = Sha256::new();
        for &name in if mode == WorkloadMode::Standard {
            SHADER_FINGERPRINT_FILES
        } else {
            targeted.as_slice()
        } {
            let payload = self
                .payloads
                .entry(name)
                .or_insert_with(|| Self::read_payload(self.dir, name));
            let Some(payload) = payload else {
                self.hashes.insert(mode, None);
                return None;
            };
            hash.update(name.as_bytes());
            hash.update(payload);
        }
        let fingerprint = hex::encode(hash.finalize());
        self.hashes.insert(mode, Some(fingerprint.clone()));
        Some(fingerprint)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CalibrationDevice {
    pub gpu: String,
    pub driver: String,
}

/// Outcome of the latest comparison, separate from the retained qualified cap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProbeVerdict {
    #[default]
    Unmeasured,
    Qualified,
    Rejected,
    BudgetExpired,
    StartupTimeout,
    PlaybackTimeout,
    ShaderUnconfirmed,
    Inconclusive,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeEvidence {
    pub cinema: [ProbeVerdict; 3],
    pub fast: [ProbeVerdict; 3],
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    #[serde(default, skip_serializing_if = "is_zero")]
    pub matrix_version: u8,
    #[serde(default, skip_serializing_if = "standard_mode")]
    pub mode: WorkloadMode,
    #[serde(default, skip_serializing_if = "eight_bit")]
    pub bit_depth: SampleDepth,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional: Vec<Workload>,
    #[serde(skip)]
    pub matrix_issue: Option<String>,
    #[serde(skip)]
    pub invalid_base: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_attempt: Option<ProbeEvidence>,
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

pub const CALIBRATION_MATRIX: &str = "neon-calibration-matrix.json";
pub const BATTERY_MATRIX: &str = "neon-battery-matrix.json";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MatrixRecord {
    version: u8,
    base_sha256: String,
    records: Vec<Workload>,
}

fn is_zero(version: &u8) -> bool {
    *version == 0
}
fn standard_mode(mode: &WorkloadMode) -> bool {
    *mode == WorkloadMode::Standard
}

fn standard_source() -> [u64; 2] {
    [1280, 720]
}

impl Workload {
    pub fn fingerprint(dir: &Path) -> Option<String> {
        Self::fingerprint_for(dir, WorkloadMode::Standard)
    }

    pub fn fingerprint_for(dir: &Path, mode: WorkloadMode) -> Option<String> {
        Fingerprints::new(dir).fingerprint(mode)
    }

    pub fn load(dir: &Path) -> Option<Self> {
        Self::load_record(dir, "neon-calibration.json", &mut Fingerprints::new(dir))
    }
    pub fn load_battery(dir: &Path) -> Option<Self> {
        Self::load_record(dir, "neon-battery.json", &mut Fingerprints::new(dir))
    }
    fn load_record(dir: &Path, name: &str, fingerprints: &mut Fingerprints<'_>) -> Option<Self> {
        let path = dir.join(name);
        let meta = std::fs::symlink_metadata(&path).ok()?;
        if !meta.is_file() || meta.len() > 1024 {
            return None;
        }
        let base = std::fs::read(path).ok()?;
        let mut data: Self = serde_json::from_slice(&base).ok()?;
        if !data.mode.is_base()
            || data.matrix_version != 0
            || data.bit_depth != SampleDepth::Eight
            || !data.valid_structure()
            || !data.additional.is_empty()
        {
            return None;
        }
        data.invalid_base = !data.valid(fingerprints);
        if data.invalid_base {
            data.matrix_issue = Some("Base calibration is stale; only independently verified supplemental measurements may be used.".into());
        }
        let matrix = dir.join(if name == "neon-battery.json" {
            BATTERY_MATRIX
        } else {
            CALIBRATION_MATRIX
        });
        let meta = match std::fs::symlink_metadata(&matrix) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return (!data.invalid_base).then_some(data);
            }
            Err(_) => {
                data.matrix_issue = Some("Cannot read supplemental calibration.".into());
                return (!data.invalid_base).then_some(data);
            }
        };
        let record = meta
            .is_file()
            .then_some(meta.len())
            .filter(|&size| size <= 32768)
            .and_then(|_| std::fs::read(&matrix).ok())
            .and_then(|bytes| serde_json::from_slice::<MatrixRecord>(&bytes).ok());
        let Some(record) = record else {
            data.matrix_issue =
                Some("Supplemental calibration is invalid; base measurement retained.".into());
            return (!data.invalid_base).then_some(data);
        };
        use sha2::{Digest, Sha256};
        if record.version != 1
            || record.base_sha256 != hex::encode(Sha256::digest(&base))
            || record.records.len() > 17
        {
            data.matrix_issue = Some("Supplemental calibration does not match the base receipt; base measurement retained.".into());
            return (!data.invalid_base).then_some(data);
        }
        let mut seen = std::collections::BTreeSet::new();
        for candidate in record.records {
            if candidate.mode != data.mode
                && candidate.mode != WorkloadMode::StandardChroma
                && (candidate.mode != WorkloadMode::Standard
                    || candidate.bit_depth == SampleDepth::Eight)
                && candidate.matrix_version == 1
                && candidate.additional.is_empty()
                && candidate.valid(fingerprints)
                && candidate.api == data.api
                && candidate.gpu == data.gpu
                && candidate.driver == data.driver
                && seen.insert((candidate.mode, candidate.bit_depth))
            {
                data.additional.push(candidate);
            } else {
                data.matrix_issue = Some("Some supplemental measurements are invalid or stale; unmatched workloads remain capped.".into());
            }
        }
        (!data.invalid_base || !data.additional.is_empty()).then_some(data)
    }

    pub fn base_bytes(&self) -> Result<Vec<u8>, serde_json::Error> {
        if !self.mode.is_base() || self.bit_depth != SampleDepth::Eight || self.invalid_base {
            return Err(serde::ser::Error::custom(
                "Only an 8-bit standard measurement can be a base receipt",
            ));
        }
        let mut base = self.clone();
        base.matrix_version = 0;
        base.additional.clear();
        serde_json::to_vec(&base)
    }

    pub fn matrix_bytes(&self, exact_base: &[u8]) -> Result<Vec<u8>, serde_json::Error> {
        use sha2::{Digest, Sha256};
        serde_json::to_vec(&MatrixRecord {
            version: 1,
            base_sha256: hex::encode(Sha256::digest(exact_base)),
            records: self.additional.clone(),
        })
    }

    fn valid(&self, fingerprints: &mut Fingerprints<'_>) -> bool {
        self.valid_structure()
            && fingerprints.fingerprint(self.mode).as_ref() == Some(&self.shaders)
    }

    fn valid_structure(&self) -> bool {
        self.matrix_version <= 1
            && self
                .mode
                .geometry_matches(self.source, [self.width.into(), self.height.into()])
            && self.cinema != HardwareTier::Purist
            && self.fast != HardwareTier::Purist
            && self.fast <= self.cinema
            && (!self.cinema_tight || self.cinema == HardwareTier::Balanced)
            && (self.fast_qualified != Some(false) || self.fast == HardwareTier::Lite)
            && matches!(self.api.as_str(), "vulkan" | "d3d11" | "opengl")
    }

    pub fn summary(&self) -> String {
        let latest = self
            .latest_attempt
            .as_ref()
            .map_or(String::new(), |attempt| {
                let row = |verdicts: &[ProbeVerdict; 3]| {
                    verdicts
                        .iter()
                        .map(|v| match v {
                            ProbeVerdict::Unmeasured => "not tested",
                            ProbeVerdict::Qualified => "qualified",
                            ProbeVerdict::Rejected => "rejected",
                            ProbeVerdict::BudgetExpired => "budget expired",
                            ProbeVerdict::StartupTimeout => "startup timeout",
                            ProbeVerdict::PlaybackTimeout => "playback timeout",
                            ProbeVerdict::ShaderUnconfirmed => "shader unconfirmed",
                            ProbeVerdict::Inconclusive => "inconclusive",
                        })
                        .collect::<Vec<_>>()
                        .join("/")
                };
                format!(
                    " · latest Lite/Balanced/High: 24 fps {}; 60 fps {}",
                    row(&attempt.cinema),
                    row(&attempt.fast)
                )
            });
        if self.invalid_base {
            return format!("{} · stale base measurement (not used)", self.mode.label());
        }
        format!(
            "{} · {} · {}×{} → {}×{} · 24 fps {} · 60 fps {}{}{}",
            self.mode.label(),
            self.bit_depth.label(),
            self.source[0],
            self.source[1],
            self.width,
            self.height,
            self.cinema.as_str(),
            self.fast.as_str(),
            if self.fast_qualified == Some(false) {
                " (not qualified)"
            } else {
                ""
            },
            latest,
        )
    }

    pub fn chroma_followup(&self) -> Option<&'static str> {
        let mode = WorkloadMode::ChromaUpscale720p;
        (self.mode != WorkloadMode::StandardChroma
            && (self.cinema == HardwareTier::Lite || self.source == [854, 480])
            && mode.geometry_matches(mode.source(), [self.width.into(), self.height.into()])
            && !self
                .additional
                .iter()
                .any(|record| record.mode == mode && record.bit_depth == SampleDepth::Eight))
        .then_some("neon calibrate --workload chroma-upscale-720p")
    }

    pub fn maximum_tier(&self) -> HardwareTier {
        self.measurements()
            .map(|record| record.cinema)
            .max()
            .unwrap_or(self.cinema)
    }

    pub fn measurements(&self) -> impl Iterator<Item = &Self> {
        std::iter::once(self)
            .filter(|record| !record.invalid_base)
            .chain(self.additional.iter())
    }

    pub fn merge_measurement(&mut self, record: Self) -> Result<(), &'static str> {
        if record.mode == self.mode
            || record.mode == WorkloadMode::StandardChroma
            || (record.mode == WorkloadMode::Standard && record.bit_depth != SampleDepth::Eight)
            || record.invalid_base
            || record.matrix_version != 1
            || !record
                .mode
                .geometry_matches(record.source, [record.width.into(), record.height.into()])
            || record.cinema == HardwareTier::Purist
            || record.fast > record.cinema
            || !record.additional.is_empty()
            || self.api != record.api
            || self.gpu != record.gpu
            || self.driver != record.driver
        {
            return Err(
                "Renderer or device differs from stored calibration; run standard calibration first",
            );
        }
        self.additional
            .retain(|old| (old.mode, old.bit_depth) != (record.mode, record.bit_depth));
        self.additional.push(record);
        self.additional
            .sort_by_key(|record| (record.mode, record.bit_depth));
        self.matrix_issue = None;
        Ok(())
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
        WorkloadMode::Standard
            .shader_chain(tier)
            .contains(&shader.rsplit('/').next().unwrap_or(shader))
    }

    pub fn qualified_shader(&self, tier: HardwareTier, shader: &str) -> bool {
        self.mode
            .shader_chain(tier)
            .contains(&shader.rsplit('/').next().unwrap_or(shader))
    }

    pub fn permits_expensive_shaders(&self) -> bool {
        !self.invalid_base
            && self.mode.uses_expensive_shaders()
            && self.cinema > HardwareTier::Lite
            && self
                .gpu
                .as_deref()
                .is_some_and(|v| !v.trim().is_empty() && !v.eq_ignore_ascii_case("unknown"))
            && self
                .driver
                .as_deref()
                .is_some_and(|v| !v.trim().is_empty() && !v.eq_ignore_ascii_case("unknown"))
    }

    pub fn qualified_automatic_shader(
        &self,
        tier: HardwareTier,
        shader: &str,
        device: Option<&CalibrationDevice>,
    ) -> bool {
        self.qualified_shader(tier, shader)
            && (matches!(
                shader.rsplit('/').next().unwrap_or(shader),
                "CfL_Prediction.glsl" | "CfL_Prediction_Lite.glsl"
            ) || (self.permits_expensive_shaders()
                && device.is_some_and(|device| {
                    self.gpu.as_deref() == Some(device.gpu.as_str())
                        && self.driver.as_deref() == Some(device.driver.as_str())
                })))
    }

    pub fn limit(
        &self,
        input: [u32; 2],
        output: [u32; 2],
        hz: f64,
        api: &str,
    ) -> Option<HardwareTier> {
        if self.invalid_base
            || self.api != api
            || input.contains(&0)
            || output.contains(&0)
            || !(1.0..=240.0).contains(&hz)
        {
            return None;
        }
        if self.mode.bounds_smaller() {
            if u64::from(input[0]) > self.source[0]
                || u64::from(input[1]) > self.source[1]
                || output[0] > self.width
                || output[1] > self.height
            {
                return None;
            }
        } else if input.map(u64::from) != self.source || output != [self.width, self.height] {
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
    fn additional_measurements_distinguish_same_workload_at_two_depths() {
        let dir = std::env::temp_dir().join(format!("neon-depth-matrix-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("shaders")).unwrap();
        for name in SHADER_FINGERPRINT_FILES
            .iter()
            .copied()
            .chain(["FSRCNNX_x2_8-0-4-1.glsl", "SSimDownscaler.glsl"])
        {
            std::fs::write(dir.join("shaders").join(name), name.as_bytes()).unwrap();
        }
        let mut base = Workload {
            matrix_version: 0,
            mode: WorkloadMode::Standard,
            bit_depth: SampleDepth::Eight,
            additional: vec![],
            matrix_issue: None,
            invalid_base: false,
            latest_attempt: None,
            source: [1280, 720],
            cinema: Lite,
            fast: Lite,
            cinema_tight: false,
            fast_qualified: Some(true),
            width: 1920,
            height: 1080,
            api: "vulkan".into(),
            shaders: Workload::fingerprint(&dir).unwrap(),
            gpu: None,
            driver: None,
        };
        assert_eq!(
            base.chroma_followup(),
            Some("neon calibrate --workload chroma-upscale-720p")
        );
        let mut small = base.clone();
        small.source = [854, 480];
        small.width = 1366;
        small.height = 768;
        assert!(
            small.chroma_followup().is_none(),
            "a small display must not be offered a geometry it cannot measure"
        );
        let mut target = base.clone();
        target.mode = WorkloadMode::ChromaUpscale720p;
        target.matrix_version = 1;
        target.cinema = Balanced;
        target.shaders = Workload::fingerprint_for(&dir, target.mode).unwrap();
        base.merge_measurement(target.clone()).unwrap();
        target.bit_depth = SampleDepth::Ten;
        target.cinema = High;
        assert!(target.base_bytes().is_err());
        base.merge_measurement(target.clone()).unwrap();
        assert_eq!(base.additional.len(), 2);
        target.cinema = Balanced;
        base.merge_measurement(target).unwrap();
        assert_eq!(base.additional.len(), 2);
        assert!(base.chroma_followup().is_none());
        let bytes = base.base_bytes().unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(json.get("bit_depth").is_none());
        std::fs::write(dir.join("neon-calibration.json"), &bytes).unwrap();
        std::fs::write(
            dir.join(CALIBRATION_MATRIX),
            base.matrix_bytes(&bytes).unwrap(),
        )
        .unwrap();
        let loaded = Workload::load(&dir).unwrap();
        assert_eq!(loaded.additional.len(), 2);
        assert_eq!(loaded.additional[0].bit_depth, SampleDepth::Eight);
        assert_eq!(loaded.additional[1].bit_depth, SampleDepth::Ten);
        assert_eq!(loaded.additional[1].cinema, Balanced);
        assert!(SampleDepth::Ten.renderer_formats().contains(&"p010"));
        assert!(!SampleDepth::Eight.renderer_formats().contains(&"p010"));
        assert!(!SampleDepth::Ten.renderer_formats().contains(&"yuv444p10"));
        assert!(WorkloadMode::CinemaUpscale720p.geometry_matches([1280, 720], [1920, 1080]));
        assert!(!WorkloadMode::CinemaUpscale1080p.geometry_matches([1280, 720], [1920, 1080]));

        let mut sd = loaded.additional[0].clone();
        sd.mode = WorkloadMode::SdAnimeUpscale;
        sd.source = sd.mode.source();
        assert_eq!(
            sd.limit([716, 428], [1806, 1080], 24., "vulkan"),
            Some(Balanced)
        );
        assert_eq!(sd.limit([1280, 720], [1920, 1080], 24., "vulkan"), None);
        assert_eq!(sd.limit([716, 428], [2560, 1440], 24., "vulkan"), None);

        let mut expanded = loaded.clone();
        for mode in [
            WorkloadMode::Native1080p,
            WorkloadMode::AnimeUpscale1080p,
            WorkloadMode::CinemaUpscale1080p,
            WorkloadMode::Downscale4k,
            WorkloadMode::AnimeUpscale720p,
            WorkloadMode::CinemaUpscale720p,
            WorkloadMode::ChromaUpscale720p,
            WorkloadMode::SdAnimeUpscale,
        ] {
            for bit_depth in [SampleDepth::Eight, SampleDepth::Ten] {
                let mut record = loaded.additional[0].clone();
                record.mode = mode;
                record.bit_depth = bit_depth;
                record.source = mode.source();
                if matches!(
                    mode,
                    WorkloadMode::AnimeUpscale1080p | WorkloadMode::CinemaUpscale1080p
                ) {
                    record.width = 3840;
                    record.height = 2160;
                }
                record.shaders = Workload::fingerprint_for(&dir, mode).unwrap();
                expanded.merge_measurement(record).unwrap();
            }
        }
        assert_eq!(expanded.additional.len(), 16);
        std::fs::write(
            dir.join(CALIBRATION_MATRIX),
            expanded.matrix_bytes(&bytes).unwrap(),
        )
        .unwrap();
        let loaded = Workload::load(&dir).unwrap();
        assert_eq!(loaded.additional.len(), 16);
        assert!(loaded.matrix_issue.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn independent_chroma_receipt_survives_stale_legacy_neural_base() {
        let dir =
            std::env::temp_dir().join(format!("neon-independent-receipt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let shaders = dir.join("shaders");
        std::fs::create_dir(&shaders).unwrap();
        for name in SHADER_FINGERPRINT_FILES {
            std::fs::write(shaders.join(name), name.as_bytes()).unwrap();
        }
        let mut base: Workload = serde_json::from_value(serde_json::json!({
            "cinema":"high", "fast":"balanced", "width":1920,"height":1080,
            "api":"vulkan", "gpu":"fixture", "driver":"driver", "shaders":Workload::fingerprint(&dir).unwrap()
        })).unwrap();
        let mut chroma = base.clone();
        chroma.mode = WorkloadMode::ChromaUpscale720p;
        chroma.matrix_version = 1;
        chroma.shaders = Workload::fingerprint_for(&dir, chroma.mode).unwrap();
        base.merge_measurement(chroma).unwrap();
        let bytes = base.base_bytes().unwrap();
        std::fs::write(dir.join("neon-calibration.json"), &bytes).unwrap();
        std::fs::write(
            dir.join(CALIBRATION_MATRIX),
            base.matrix_bytes(&bytes).unwrap(),
        )
        .unwrap();
        std::fs::write(shaders.join("ArtCNN_C4F16.glsl"), b"changed").unwrap();
        let loaded = Workload::load(&dir).unwrap();
        assert!(loaded.invalid_base);
        assert_eq!(
            loaded.measurements().map(|r| r.mode).collect::<Vec<_>>(),
            [WorkloadMode::ChromaUpscale720p]
        );
        assert_eq!(loaded.maximum_tier(), High);
        assert_eq!(loaded.limit([1280, 720], [1920, 1080], 24., "vulkan"), None);
        assert_eq!(
            loaded.additional[0].limit([1280, 720], [1920, 1080], 24., "vulkan"),
            Some(High)
        );
        std::fs::write(shaders.join("CfL_Prediction.glsl"), b"changed too").unwrap();
        assert!(Workload::load(&dir).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn startup_fingerprints_share_shader_bytes_only_within_one_snapshot() {
        let dir =
            std::env::temp_dir().join(format!("neon-fingerprint-snapshot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("shaders")).unwrap();
        for name in SHADER_FINGERPRINT_FILES {
            std::fs::write(dir.join("shaders").join(name), name.as_bytes()).unwrap();
        }
        use sha2::{Digest, Sha256};
        let mut legacy_hash = Sha256::new();
        for name in SHADER_FINGERPRINT_FILES {
            let bytes = std::fs::read(dir.join("shaders").join(name)).unwrap();
            legacy_hash.update(name.as_bytes());
            legacy_hash.update((bytes.len() as u64).to_le_bytes());
            legacy_hash.update(&bytes);
        }
        assert_eq!(
            Workload::fingerprint(&dir).unwrap(),
            hex::encode(legacy_hash.finalize())
        );
        let mode = WorkloadMode::Native1080p;
        let expected_native = Workload::fingerprint_for(&dir, mode).unwrap();
        let mut snapshot = Fingerprints::new(&dir);
        let expected = snapshot.fingerprint(WorkloadMode::Standard).unwrap();
        assert_eq!(snapshot.payloads.len(), 4);
        std::fs::write(dir.join("shaders/CfL_Prediction.glsl"), b"changed").unwrap();
        assert_eq!(
            snapshot.fingerprint(WorkloadMode::Standard),
            Some(expected.clone())
        );
        assert_eq!(snapshot.fingerprint(mode), Some(expected_native.clone()));
        assert_eq!(snapshot.payloads.len(), 4);
        assert_ne!(Workload::fingerprint_for(&dir, mode), Some(expected_native));
        assert_ne!(Workload::fingerprint(&dir), Some(expected));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn matrix_preserves_legacy_base_and_qualifies_only_matching_geometry_and_chain() {
        let dir = std::env::temp_dir().join(format!("neon-workload-matrix-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("neon-calibration.json");
        let legacy = serde_json::json!({
            "source":[1280,720], "cinema":"lite", "fast":"lite", "width":1920, "height":1080,
            "api":"vulkan", "shaders":Workload::fingerprint(&dir).unwrap(),
            "fast_qualified":true, "gpu":"fixture"
        });
        std::fs::write(&path, legacy.to_string()).unwrap();
        let mut base = Workload::load(&dir).unwrap();
        assert_eq!(base.matrix_version, 0);
        assert_eq!(base.maximum_tier(), Lite);
        let record = |mode: WorkloadMode, width, height| Workload {
            matrix_version: 1,
            mode,
            bit_depth: SampleDepth::Eight,
            additional: Vec::new(),
            matrix_issue: None,
            invalid_base: false,
            latest_attempt: None,
            source: mode.source(),
            cinema: High,
            fast: Balanced,
            cinema_tight: false,
            fast_qualified: Some(true),
            width,
            height,
            api: "vulkan".into(),
            shaders: Workload::fingerprint_for(&dir, mode).unwrap(),
            gpu: Some("fixture".into()),
            driver: None,
        };
        let cinema = record(WorkloadMode::CinemaUpscale1080p, 3840, 2160);
        let downscale = record(WorkloadMode::Downscale4k, 1920, 1080);
        assert_eq!(
            cinema.limit([1920, 1080], [3840, 2160], 24., "vulkan"),
            Some(High)
        );
        assert_eq!(
            cinema.limit([1920, 1080], [3840, 2160], 60., "vulkan"),
            Some(Balanced)
        );
        assert_eq!(
            cinema.limit([1920, 1080], [2560, 1440], 24., "vulkan"),
            None
        );
        assert_eq!(cinema.limit([1280, 720], [3840, 2160], 24., "vulkan"), None);
        assert_eq!(cinema.limit([1920, 1080], [3840, 2160], 24., "d3d11"), None);
        assert!(cinema.qualified_shader(High, "FSRCNNX_x2_8-0-4-1.glsl"));
        assert!(!cinema.qualified_shader(High, "ArtCNN_C4F32.glsl"));
        assert!(downscale.qualified_shader(High, "SSimDownscaler.glsl"));
        assert!(!downscale.qualified_shader(High, "FSRCNNX_x2_8-0-4-1.glsl"));
        base.merge_measurement(cinema).unwrap();
        base.merge_measurement(downscale).unwrap();
        let exact_base = std::fs::read(&path).unwrap();
        let serialized = base.base_bytes().unwrap();
        let base_json: serde_json::Value = serde_json::from_slice(&serialized).unwrap();
        for name in [
            "matrix_version",
            "mode",
            "bit_depth",
            "additional",
            "matrix_issue",
        ] {
            assert!(
                base_json.get(name).is_none(),
                "old manager would reject {name}"
            );
        }
        std::fs::write(
            dir.join(CALIBRATION_MATRIX),
            base.matrix_bytes(&exact_base).unwrap(),
        )
        .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), exact_base);
        let mut loaded = Workload::load(&dir).unwrap();
        assert_eq!(loaded.cinema, Lite);
        assert_eq!(loaded.maximum_tier(), High);
        assert_eq!(loaded.additional.len(), 2);
        let mut changed = record(WorkloadMode::Native1080p, 1920, 1080);
        changed.gpu = Some("other".into());
        assert!(loaded.merge_measurement(changed).is_err());
        assert_eq!(loaded.additional.len(), 2);
        loaded
            .merge_measurement(record(WorkloadMode::CinemaUpscale1080p, 2560, 1440))
            .unwrap();
        assert_eq!(loaded.additional.len(), 2);
        let mut reformatted = exact_base;
        reformatted.push(b' ');
        std::fs::write(&path, reformatted).unwrap();
        let mismatch = Workload::load(&dir).unwrap();
        assert_eq!(mismatch.cinema, Lite);
        assert!(mismatch.additional.is_empty());
        assert!(mismatch.matrix_issue.is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn uses_active_picture_and_rate_and_rejects_wrong_backend() {
        let w = Workload {
            matrix_version: 0,
            mode: WorkloadMode::Standard,
            bit_depth: SampleDepth::Eight,
            additional: Vec::new(),
            matrix_issue: None,
            invalid_base: false,
            latest_attempt: None,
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
            matrix_version: 0,
            mode: WorkloadMode::Standard,
            bit_depth: SampleDepth::Eight,
            additional: Vec::new(),
            matrix_issue: None,
            invalid_base: false,
            latest_attempt: None,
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
            matrix_version: 0,
            mode: WorkloadMode::Standard,
            bit_depth: SampleDepth::Eight,
            additional: Vec::new(),
            matrix_issue: None,
            invalid_base: false,
            latest_attempt: None,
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
