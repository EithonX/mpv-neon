pub mod compiler;
pub mod presets;
pub mod sparse;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const CURRENT_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("invalid or ambiguous settings edit")]
    InvalidEdit,
    #[error("failed to parse neon.toml: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("failed to serialize neon.toml: {0}")]
    Serialize(#[from] toml::ser::Error),
    #[error("unsupported schema_version {0}, expected 1 or 2")]
    UnsupportedSchema(u32),
    #[error("invalid accent_color '{0}', expected #RRGGBB hex")]
    InvalidAccentColor(String),
    #[error("default_volume {0} out of range 0..=200")]
    InvalidVolume(u32),
    #[error("subtitle font_size {0} out of range 12..=120")]
    InvalidFontSize(u32),
    #[error("invalid subtitle font '{0}': must not contain newlines or single quotes")]
    InvalidFont(String),
    #[error("invalid language code '{0}': must not contain newlines or commas")]
    InvalidLang(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HardwareTier {
    Purist,
    Lite,
    Balanced,
    High,
}

impl HardwareTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Purist => "purist",
            Self::Lite => "lite",
            Self::Balanced => "balanced",
            Self::High => "high",
        }
    }

    pub(crate) fn step_down(self) -> Option<Self> {
        match self {
            Self::High => Some(Self::Balanced),
            Self::Balanced => Some(Self::Lite),
            Self::Lite => Some(Self::Purist),
            Self::Purist => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TierSetting {
    #[default]
    Auto,
    Lite,
    Balanced,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ShaderMode {
    #[default]
    Auto,
    Purist,
    Anime,
    Cinema,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DebandMode {
    On,
    #[default]
    #[serde(alias = "auto")]
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AcousticsMode {
    #[default]
    Reference,
    Night,
    Headphones,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SubtitleMode {
    #[default]
    Primary,
    Dual,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SecondarySubPosition {
    #[default]
    Bottom,
    Top,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum InputPreset {
    #[default]
    Default,
    Potplayer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    #[default]
    Stable,
    Beta,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetOs {
    Windows,
    Linux,
    MacOs,
}

impl TargetOs {
    pub fn current() -> Self {
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            Self::Linux
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NeonConfig {
    pub schema_version: u32,
    pub hardware: HardwareConfig,
    pub video: VideoConfig,
    pub audio: AudioConfig,
    pub subtitles: SubtitlesConfig,
    pub cache: CacheConfig,
    pub skip: SkipConfig,
    pub ui: UiConfig,
    pub input: InputConfig,
    pub updates: UpdatesConfig,
}

impl Default for NeonConfig {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            hardware: HardwareConfig::default(),
            video: VideoConfig::default(),
            audio: AudioConfig::default(),
            subtitles: SubtitlesConfig::default(),
            cache: CacheConfig::default(),
            skip: SkipConfig::default(),
            ui: UiConfig::default(),
            input: InputConfig::default(),
            updates: UpdatesConfig::default(),
        }
    }
}

impl NeonConfig {
    pub fn from_toml_str(src: &str) -> Result<Self, ConfigError> {
        let sparse = sparse::SparseConfig::from_toml_str(src)?;
        Ok(sparse::resolve_sparse(&sparse, &Self::default())?.effective)
    }

    pub fn from_install(src: &str, dir: &std::path::Path) -> Result<Self, ConfigError> {
        let sparse = sparse::SparseConfig::from_toml_str(src)?;
        let mut cfg = sparse::resolve_sparse(&sparse, &Self::default())?.effective;
        if sparse.schema_version == sparse::SPARSE_SCHEMA_VERSION
            && let Some(tier) = crate::workload::Calibration::load(dir).tier
        {
            cfg.hardware.calibrated_tier = tier;
        }
        Ok(cfg)
    }

    pub fn from_install_with_measurements(
        src: &str,
        dir: &std::path::Path,
    ) -> Result<(Self, crate::workload::PowerCalibration), ConfigError> {
        let sparse = sparse::SparseConfig::from_toml_str(src)?;
        let mut cfg = sparse::resolve_sparse(&sparse, &Self::default())?.effective;
        let measurements = crate::workload::PowerCalibration::load(dir);
        if sparse.schema_version == sparse::SPARSE_SCHEMA_VERSION
            && let Some(tier) = measurements.ac.tier
        {
            cfg.hardware.calibrated_tier = tier;
        }
        Ok((cfg, measurements))
    }

    pub fn to_toml_string(&self) -> Result<String, ConfigError> {
        self.validate()?;
        Ok(toml::to_string_pretty(self)?)
    }

    pub(crate) fn validate(&self) -> Result<(), ConfigError> {
        if self.schema_version != CURRENT_SCHEMA_VERSION {
            return Err(ConfigError::UnsupportedSchema(self.schema_version));
        }
        if !is_valid_hex_color(&self.ui.accent_color) {
            return Err(ConfigError::InvalidAccentColor(
                self.ui.accent_color.clone(),
            ));
        }
        if self.audio.default_volume > 200 {
            return Err(ConfigError::InvalidVolume(self.audio.default_volume));
        }
        if !(12..=120).contains(&self.subtitles.font_size) {
            return Err(ConfigError::InvalidFontSize(self.subtitles.font_size));
        }
        if self.subtitles.font.contains('\'')
            || self
                .subtitles
                .font
                .chars()
                .any(crate::title::unsafe_display_char)
        {
            return Err(ConfigError::InvalidFont(self.subtitles.font.clone()));
        }
        for lang in self.audio.alang.iter().chain(self.subtitles.slang.iter()) {
            if lang.is_empty()
                || lang.len() > 64
                || !lang.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                || lang
                    .split(['-', '_'])
                    .any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric()))
            {
                return Err(ConfigError::InvalidLang(lang.clone()));
            }
        }
        Ok(())
    }

    pub fn effective_tier(&self) -> HardwareTier {
        match self.hardware.tier {
            TierSetting::Auto => self.hardware.calibrated_tier,
            TierSetting::Lite => HardwareTier::Lite,
            TierSetting::Balanced => HardwareTier::Balanced,
            TierSetting::High => HardwareTier::High,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HardwareConfig {
    pub tier: TierSetting,
    pub calibrated_tier: HardwareTier,
    pub battery_guard: bool,
    pub drop_governor: bool,
}

impl Default for HardwareConfig {
    fn default() -> Self {
        Self {
            tier: TierSetting::Auto,
            calibrated_tier: HardwareTier::Balanced,
            battery_guard: false,
            drop_governor: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VideoConfig {
    pub shader_mode: ShaderMode,
    pub deband_mode: DebandMode,
    pub smooth_pans: bool,
    pub icc_auto: bool,
}

impl Default for VideoConfig {
    fn default() -> Self {
        Self {
            shader_mode: ShaderMode::Auto,
            deband_mode: DebandMode::Off,
            smooth_pans: false,
            icc_auto: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AudioConfig {
    pub acoustics: AcousticsMode,
    pub alang: Vec<String>,
    pub default_volume: u32,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            acoustics: AcousticsMode::Reference,
            alang: vec!["en".to_string(), "ja".to_string()],
            default_volume: 70,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SubtitlesConfig {
    pub slang: Vec<String>,
    pub smart_subs: bool,
    pub always_dialogue: bool,
    pub prefer_accessibility: bool,
    pub allow_translation_second: bool,
    pub dubtitles_only: bool,
    pub default_mode: SubtitleMode,
    pub secondary_position: SecondarySubPosition,
    pub font: String,
    pub font_size: u32,
}

impl Default for SubtitlesConfig {
    fn default() -> Self {
        Self {
            slang: vec!["en".to_string()],
            smart_subs: true,
            always_dialogue: true,
            prefer_accessibility: false,
            allow_translation_second: false,
            dubtitles_only: false,
            default_mode: SubtitleMode::Primary,
            secondary_position: SecondarySubPosition::Bottom,
            font: "Inter Medium".to_string(),
            font_size: 40,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CacheConfig {
    pub enabled: bool,
    pub network_only: bool,
    pub disk_buffer: bool,
    pub ram_override_mib: u64,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            network_only: true,
            disk_buffer: false,
            ram_override_mib: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SkipConfig {
    pub enabled: bool,
    pub aniskip: bool,
    pub auto_skip: bool,
}

impl Default for SkipConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            aniskip: false,
            auto_skip: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiConfig {
    pub accent_color: String,
    pub idle_hub: bool,
    pub hub_history: bool,
    pub show_recent: bool,
    pub render_hud: bool,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            accent_color: "#FF8232".to_string(),
            idle_hub: true,
            hub_history: true,
            show_recent: true,
            render_hud: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InputConfig {
    pub preset: InputPreset,
}

impl Default for InputConfig {
    fn default() -> Self {
        Self {
            preset: InputPreset::Default,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UpdatesConfig {
    pub channel: UpdateChannel,
}

impl Default for UpdatesConfig {
    fn default() -> Self {
        Self {
            channel: UpdateChannel::Stable,
        }
    }
}

fn is_valid_hex_color(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() == 7 && bytes[0] == b'#' && bytes[1..].iter().all(u8::is_ascii_hexdigit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_round_trips_toml() {
        let cfg = NeonConfig::default();
        let serialized = cfg.to_toml_string().expect("serialize default");
        let parsed = NeonConfig::from_toml_str(&serialized).expect("parse serialized");
        assert_eq!(cfg, parsed);
    }

    #[test]
    fn rejects_invalid_accent_color_and_schema() {
        let mut cfg = NeonConfig::default();
        cfg.ui.accent_color = "FF8232".to_string();
        assert!(matches!(
            cfg.validate(),
            Err(ConfigError::InvalidAccentColor(_))
        ));

        cfg.ui.accent_color = "#FF8232".to_string();
        cfg.schema_version = 99;
        assert!(matches!(
            cfg.validate(),
            Err(ConfigError::UnsupportedSchema(99))
        ));
    }

    #[test]
    fn full_dialogue_follows_default_unless_explicitly_disabled() {
        assert!(NeonConfig::default().subtitles.always_dialogue);
        for schema in [1, 2] {
            let raw = format!("schema_version={schema}\n");
            assert!(
                NeonConfig::from_toml_str(&raw)
                    .unwrap()
                    .subtitles
                    .always_dialogue
            );
            let raw = format!("{raw}[subtitles]\nalways_dialogue=false\n");
            assert!(
                !NeonConfig::from_toml_str(&raw)
                    .unwrap()
                    .subtitles
                    .always_dialogue
            );
        }
    }

    #[test]
    fn legacy_calibration_is_independent_of_external_machine_state() {
        let dir = std::env::temp_dir().join(format!(
            "neon-config-legacy-calibration-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("neon-calibration.json"), r#""high""#).unwrap();
        let legacy_default = NeonConfig::from_install("schema_version = 1", &dir).unwrap();
        assert_eq!(legacy_default.effective_tier(), HardwareTier::Balanced);
        let legacy_explicit = NeonConfig::from_install(
            "schema_version = 1\n[hardware]\ncalibrated_tier = 'lite'",
            &dir,
        )
        .unwrap();
        assert_eq!(legacy_explicit.effective_tier(), HardwareTier::Lite);
        let sparse = NeonConfig::from_install("schema_version = 2", &dir).unwrap();
        assert_eq!(sparse.effective_tier(), HardwareTier::High);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_schema_is_legacy_for_all_readers_and_bom_is_not_a_version() {
        let dir =
            std::env::temp_dir().join(format!("neon-config-schema-reader-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("neon-calibration.json"), r#""high""#).unwrap();
        for raw in [
            "[hardware]\ncalibrated_tier='lite'\n[audio]\ndefault_volume=55",
            "\u{feff}[hardware]\r\ncalibrated_tier='lite'\r\n[audio]\r\ndefault_volume=55",
            "schema_version=1\n[hardware]\ncalibrated_tier='lite'\n[audio]\ndefault_volume=55",
        ] {
            let sparse = sparse::SparseConfig::from_toml_str(raw).unwrap();
            assert_eq!(sparse.schema_version, 1);
            let cfg = NeonConfig::from_toml_str(raw).unwrap();
            assert_eq!(cfg.hardware.calibrated_tier, HardwareTier::Lite);
            assert_eq!(cfg.audio.default_volume, 55);
            assert_eq!(NeonConfig::from_install(raw, &dir).unwrap(), cfg);
            let portable = sparse::portable(raw).unwrap();
            let exported = sparse::SparseConfig::from_toml_str(&portable).unwrap();
            assert_eq!(exported.schema_version, 2);
            assert_eq!(exported.hardware.calibrated_tier, None);
            assert_eq!(exported.audio.default_volume, Some(55));
            assert_eq!(
                NeonConfig::from_install(&portable, &dir)
                    .unwrap()
                    .hardware
                    .calibrated_tier,
                HardwareTier::High
            );
        }
        for raw in ["", "\u{feff}# empty"] {
            assert_eq!(
                sparse::SparseConfig::from_toml_str(raw)
                    .unwrap()
                    .schema_version,
                1
            );
            assert_eq!(
                NeonConfig::from_install(raw, &dir)
                    .unwrap()
                    .hardware
                    .calibrated_tier,
                HardwareTier::Balanced
            );
            assert_eq!(sparse::portable(raw).unwrap(), "schema_version = 2\n");
        }
        for raw in [
            "schema_version=0",
            "schema_version=99",
            "schema_version='2'",
            "[hardware]\nunknown=true",
        ] {
            assert!(NeonConfig::from_toml_str(raw).is_err());
            assert!(sparse::portable(raw).is_err());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn effective_tier_respects_override_and_auto() {
        let mut cfg = NeonConfig::default();
        cfg.hardware.calibrated_tier = HardwareTier::Lite;
        assert_eq!(cfg.effective_tier(), HardwareTier::Lite);

        cfg.hardware.tier = TierSetting::High;
        assert_eq!(cfg.effective_tier(), HardwareTier::High);
    }

    #[test]
    fn validates_font_and_language_codes_against_injection() {
        for control in [
            '\0', '\u{001b}', '\u{0085}', '\u{2028}', '\u{2029}', '\u{200f}',
        ] {
            let mut cfg = NeonConfig::default();
            cfg.subtitles.font = format!("Noto{control}Sans");
            assert!(matches!(cfg.validate(), Err(ConfigError::InvalidFont(_))));
        }
        let mut cfg = NeonConfig::default();
        cfg.subtitles.font = "নোটো সান্স".into();
        assert!(cfg.validate().is_ok());

        let mut bad_font_nl = NeonConfig::default();
        bad_font_nl.subtitles.font = "Noto Sans\nvo=null".to_string();
        assert!(matches!(
            bad_font_nl.validate(),
            Err(ConfigError::InvalidFont(_))
        ));

        let mut bad_font_quote = NeonConfig::default();
        bad_font_quote.subtitles.font = "Noto'Sans".to_string();
        assert!(matches!(
            bad_font_quote.validate(),
            Err(ConfigError::InvalidFont(_))
        ));

        let mut bad_alang = NeonConfig::default();
        bad_alang.audio.alang = vec!["ja,en".to_string()];
        assert!(matches!(
            bad_alang.validate(),
            Err(ConfigError::InvalidLang(_))
        ));

        let mut bad_slang = NeonConfig::default();
        bad_slang.subtitles.slang = vec!["en\nfoo".to_string()];
        assert!(matches!(
            bad_slang.validate(),
            Err(ConfigError::InvalidLang(_))
        ));
    }

    #[test]
    fn language_preferences_reject_empty_tokens_and_configuration_metacharacters() {
        for value in [
            "",
            "en # comment",
            " en",
            "en ",
            "en#foo",
            "en--US",
            "-ja",
            "en,",
            "en\tUS",
            "日本語",
        ] {
            let mut cfg = NeonConfig::default();
            cfg.audio.alang = vec![value.to_string()];
            assert!(
                matches!(cfg.validate(), Err(ConfigError::InvalidLang(_))),
                "{value:?}"
            );
        }
        let mut cfg = NeonConfig::default();
        cfg.audio.alang = vec![
            "ja".into(),
            "zh-Hans".into(),
            "pt_BR".into(),
            "es-419".into(),
        ];
        cfg.subtitles.slang = vec![];
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn rejects_unknown_toml_keys() {
        let bad_top = "schema_version = 1\nunknown_top_key = true\n";
        assert!(NeonConfig::from_toml_str(bad_top).is_err());

        let bad_nested = "schema_version = 1\n[video]\nshader_modee = 'anime'\n";
        assert!(NeonConfig::from_toml_str(bad_nested).is_err());
    }

    #[test]
    fn generated_configs_round_trip_toml() {
        let mut state = 0x1656_6679_19e3_779du64;
        let mut next = move || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as usize
        };
        for _ in 0..128 {
            let mut cfg = NeonConfig::default();
            cfg.ui.accent_color = format!("#{:06X}", next() % 0x100_0000);
            cfg.audio.default_volume = (next() % 201) as u32;
            cfg.subtitles.font_size = 12 + (next() % 109) as u32;
            cfg.hardware.tier = match next() % 4 {
                0 => TierSetting::Auto,
                1 => TierSetting::Lite,
                2 => TierSetting::Balanced,
                _ => TierSetting::High,
            };
            let serialized = cfg.to_toml_string().expect("serialize generated");
            let parsed = NeonConfig::from_toml_str(&serialized).expect("parse generated");
            assert_eq!(cfg, parsed);
        }
    }
}
