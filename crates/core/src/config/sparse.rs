//! N02: Sparse schema (v2), pure resolver with source tracing, baseline index,
//! migration preview, lossless targeted TOML editing, and generated settings reference.
//!
//! Sparse documents resolve into the version 1 effective structure used by the compiler.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{
    AcousticsMode, ConfigError, DebandMode, HardwareTier, InputPreset, NeonConfig,
    SecondarySubPosition, ShaderMode, SubtitleMode, TierSetting, UpdateChannel,
};

pub const SPARSE_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingSource {
    ReleaseDefault,
    UserPin,
    MigratedPin,
    MigratedInherited,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingTrace {
    pub key: String,
    pub effective: String,
    pub release_default: String,
    pub source: SettingSource,
}

impl SettingTrace {
    pub fn explain(&self) -> String {
        match self.source {
            SettingSource::ReleaseDefault | SettingSource::MigratedInherited => {
                format!("{} · release default · follows updates", self.effective)
            }
            SettingSource::UserPin | SettingSource::MigratedPin => format!(
                "{} · set in neon.toml · release offers {}",
                self.effective, self.release_default
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedConfig {
    pub effective: NeonConfig,
    pub traces: BTreeMap<String, SettingTrace>,
}

impl ResolvedConfig {
    pub fn explain(&self, key: &str) -> Option<String> {
        self.traces.get(key).map(SettingTrace::explain)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SparseHardwareConfig {
    pub tier: Option<TierSetting>,
    pub calibrated_tier: Option<HardwareTier>,
    pub battery_guard: Option<bool>,
    pub drop_governor: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SparseVideoConfig {
    pub shader_mode: Option<ShaderMode>,
    pub deband_mode: Option<DebandMode>,
    pub smooth_pans: Option<bool>,
    pub icc_auto: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SparseAudioConfig {
    pub acoustics: Option<AcousticsMode>,
    pub alang: Option<Vec<String>>,
    pub default_volume: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SparseSubtitlesConfig {
    pub slang: Option<Vec<String>>,
    pub smart_subs: Option<bool>,
    pub always_dialogue: Option<bool>,
    pub prefer_accessibility: Option<bool>,
    pub allow_translation_second: Option<bool>,
    pub dubtitles_only: Option<bool>,
    pub default_mode: Option<SubtitleMode>,
    pub secondary_position: Option<SecondarySubPosition>,
    pub font: Option<String>,
    pub font_size: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SparseCacheConfig {
    pub enabled: Option<bool>,
    pub network_only: Option<bool>,
    pub disk_buffer: Option<bool>,
    pub ram_override_mib: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SparseSkipConfig {
    pub enabled: Option<bool>,
    pub aniskip: Option<bool>,
    pub auto_skip: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SparseUiConfig {
    pub accent_color: Option<String>,
    pub idle_hub: Option<bool>,
    pub hub_history: Option<bool>,
    pub show_recent: Option<bool>,
    pub render_hud: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SparseInputConfig {
    pub preset: Option<InputPreset>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SparseUpdatesConfig {
    pub channel: Option<UpdateChannel>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SparseConfig {
    #[serde(default = "legacy_schema_version")]
    pub schema_version: u32,
    pub hardware: SparseHardwareConfig,
    pub video: SparseVideoConfig,
    pub audio: SparseAudioConfig,
    pub subtitles: SparseSubtitlesConfig,
    pub cache: SparseCacheConfig,
    pub skip: SparseSkipConfig,
    pub ui: SparseUiConfig,
    pub input: SparseInputConfig,
    pub updates: SparseUpdatesConfig,
}

const fn legacy_schema_version() -> u32 {
    1
}

impl Default for SparseConfig {
    fn default() -> Self {
        Self {
            schema_version: SPARSE_SCHEMA_VERSION,
            hardware: SparseHardwareConfig::default(),
            video: SparseVideoConfig::default(),
            audio: SparseAudioConfig::default(),
            subtitles: SparseSubtitlesConfig::default(),
            cache: SparseCacheConfig::default(),
            skip: SparseSkipConfig::default(),
            ui: SparseUiConfig::default(),
            input: SparseInputConfig::default(),
            updates: SparseUpdatesConfig::default(),
        }
    }
}

impl SparseConfig {
    pub fn from_toml_str(raw: &str) -> Result<Self, ConfigError> {
        let stripped = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
        let parsed: Self = toml::from_str(stripped)?;
        if parsed.schema_version != 1 && parsed.schema_version != SPARSE_SCHEMA_VERSION {
            return Err(ConfigError::UnsupportedSchema(parsed.schema_version));
        }
        Ok(parsed)
    }

    pub fn to_toml_string(&self) -> Result<String, ConfigError> {
        resolve_sparse(self, &NeonConfig::default())?;
        let mut value = toml::Value::try_from(self)?;
        let table = value.as_table_mut().ok_or(ConfigError::InvalidEdit)?;
        table.retain(|_, v| v.as_table().is_none_or(|section| !section.is_empty()));
        Ok(toml::to_string_pretty(&value)?)
    }
}

fn fmt_val<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "<err>".to_string())
}

macro_rules! resolve_field {
    ($traces:expr, $key:expr, $opt:expr, $def:expr) => {{
        let def_str = fmt_val(&$def);
        match $opt.clone() {
            Some(v) => {
                let eff_str = fmt_val(&v);
                $traces.insert(
                    $key.to_string(),
                    SettingTrace {
                        key: $key.to_string(),
                        effective: eff_str,
                        release_default: def_str,
                        source: SettingSource::UserPin,
                    },
                );
                v
            }
            None => {
                $traces.insert(
                    $key.to_string(),
                    SettingTrace {
                        key: $key.to_string(),
                        effective: def_str.clone(),
                        release_default: def_str,
                        source: SettingSource::ReleaseDefault,
                    },
                );
                $def.clone()
            }
        }
    }};
}

/// Pure resolver: merges explicit pins from `sparse` on top of `defaults` and
/// records per-field source traces.
pub fn resolve_sparse(
    sparse: &SparseConfig,
    defaults: &NeonConfig,
) -> Result<ResolvedConfig, ConfigError> {
    if sparse.schema_version != 1 && sparse.schema_version != SPARSE_SCHEMA_VERSION {
        return Err(ConfigError::UnsupportedSchema(sparse.schema_version));
    }
    if sparse.schema_version == SPARSE_SCHEMA_VERSION && sparse.hardware.calibrated_tier.is_some() {
        return Err(ConfigError::InvalidEdit);
    }
    let mut traces = BTreeMap::new();
    let mut effective = defaults.clone();
    effective.schema_version = super::CURRENT_SCHEMA_VERSION;

    effective.hardware.tier = resolve_field!(
        traces,
        "hardware.tier",
        sparse.hardware.tier,
        defaults.hardware.tier
    );
    effective.hardware.calibrated_tier = resolve_field!(
        traces,
        "hardware.calibrated_tier",
        sparse.hardware.calibrated_tier,
        defaults.hardware.calibrated_tier
    );
    effective.hardware.battery_guard = resolve_field!(
        traces,
        "hardware.battery_guard",
        sparse.hardware.battery_guard,
        defaults.hardware.battery_guard
    );
    effective.hardware.drop_governor = resolve_field!(
        traces,
        "hardware.drop_governor",
        sparse.hardware.drop_governor,
        defaults.hardware.drop_governor
    );

    effective.video.shader_mode = resolve_field!(
        traces,
        "video.shader_mode",
        sparse.video.shader_mode,
        defaults.video.shader_mode
    );
    effective.video.deband_mode = resolve_field!(
        traces,
        "video.deband_mode",
        sparse.video.deband_mode,
        defaults.video.deband_mode
    );
    effective.video.smooth_pans = resolve_field!(
        traces,
        "video.smooth_pans",
        sparse.video.smooth_pans,
        defaults.video.smooth_pans
    );
    effective.video.icc_auto = resolve_field!(
        traces,
        "video.icc_auto",
        sparse.video.icc_auto,
        defaults.video.icc_auto
    );

    effective.audio.acoustics = resolve_field!(
        traces,
        "audio.acoustics",
        sparse.audio.acoustics,
        defaults.audio.acoustics
    );
    effective.audio.alang = resolve_field!(
        traces,
        "audio.alang",
        sparse.audio.alang,
        defaults.audio.alang
    );
    effective.audio.default_volume = resolve_field!(
        traces,
        "audio.default_volume",
        sparse.audio.default_volume,
        defaults.audio.default_volume
    );

    effective.subtitles.slang = resolve_field!(
        traces,
        "subtitles.slang",
        sparse.subtitles.slang,
        defaults.subtitles.slang
    );
    effective.subtitles.smart_subs = resolve_field!(
        traces,
        "subtitles.smart_subs",
        sparse.subtitles.smart_subs,
        defaults.subtitles.smart_subs
    );
    effective.subtitles.always_dialogue = resolve_field!(
        traces,
        "subtitles.always_dialogue",
        sparse.subtitles.always_dialogue,
        defaults.subtitles.always_dialogue
    );
    effective.subtitles.prefer_accessibility = resolve_field!(
        traces,
        "subtitles.prefer_accessibility",
        sparse.subtitles.prefer_accessibility,
        defaults.subtitles.prefer_accessibility
    );
    effective.subtitles.allow_translation_second = resolve_field!(
        traces,
        "subtitles.allow_translation_second",
        sparse.subtitles.allow_translation_second,
        defaults.subtitles.allow_translation_second
    );
    effective.subtitles.dubtitles_only = resolve_field!(
        traces,
        "subtitles.dubtitles_only",
        sparse.subtitles.dubtitles_only,
        defaults.subtitles.dubtitles_only
    );
    effective.subtitles.default_mode = resolve_field!(
        traces,
        "subtitles.default_mode",
        sparse.subtitles.default_mode,
        defaults.subtitles.default_mode
    );
    effective.subtitles.secondary_position = resolve_field!(
        traces,
        "subtitles.secondary_position",
        sparse.subtitles.secondary_position,
        defaults.subtitles.secondary_position
    );
    effective.subtitles.font = resolve_field!(
        traces,
        "subtitles.font",
        sparse.subtitles.font,
        defaults.subtitles.font
    );
    effective.subtitles.font_size = resolve_field!(
        traces,
        "subtitles.font_size",
        sparse.subtitles.font_size,
        defaults.subtitles.font_size
    );

    effective.cache.enabled = resolve_field!(
        traces,
        "cache.enabled",
        sparse.cache.enabled,
        defaults.cache.enabled
    );
    effective.cache.network_only = resolve_field!(
        traces,
        "cache.network_only",
        sparse.cache.network_only,
        defaults.cache.network_only
    );
    effective.cache.disk_buffer = resolve_field!(
        traces,
        "cache.disk_buffer",
        sparse.cache.disk_buffer,
        defaults.cache.disk_buffer
    );
    effective.cache.ram_override_mib = resolve_field!(
        traces,
        "cache.ram_override_mib",
        sparse.cache.ram_override_mib,
        defaults.cache.ram_override_mib
    );

    effective.skip.enabled = resolve_field!(
        traces,
        "skip.enabled",
        sparse.skip.enabled,
        defaults.skip.enabled
    );
    effective.skip.aniskip = resolve_field!(
        traces,
        "skip.aniskip",
        sparse.skip.aniskip,
        defaults.skip.aniskip
    );
    effective.skip.auto_skip = resolve_field!(
        traces,
        "skip.auto_skip",
        sparse.skip.auto_skip,
        defaults.skip.auto_skip
    );

    effective.ui.accent_color = resolve_field!(
        traces,
        "ui.accent_color",
        sparse.ui.accent_color,
        defaults.ui.accent_color
    );
    effective.ui.idle_hub = resolve_field!(
        traces,
        "ui.idle_hub",
        sparse.ui.idle_hub,
        defaults.ui.idle_hub
    );
    effective.ui.hub_history = resolve_field!(
        traces,
        "ui.hub_history",
        sparse.ui.hub_history,
        defaults.ui.hub_history
    );
    effective.ui.show_recent = resolve_field!(
        traces,
        "ui.show_recent",
        sparse.ui.show_recent,
        defaults.ui.show_recent
    );
    effective.ui.render_hud = resolve_field!(
        traces,
        "ui.render_hud",
        sparse.ui.render_hud,
        defaults.ui.render_hud
    );

    effective.input.preset = resolve_field!(
        traces,
        "input.preset",
        sparse.input.preset,
        defaults.input.preset
    );
    effective.updates.channel = resolve_field!(
        traces,
        "updates.channel",
        sparse.updates.channel,
        defaults.updates.channel
    );

    effective.validate()?;
    Ok(ResolvedConfig { effective, traces })
}

#[derive(Debug, Clone)]
pub struct BaselineSnapshot {
    pub id: &'static str,
    pub generated_toml: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MigrationClassification {
    AlreadyV2,
    KnownGeneratedBaseline,
    HandwrittenSparseV1,
    UnknownWriter,
    AmbiguousMultiBaseline,
}

#[derive(Debug, Clone)]
pub struct MigrationPreview {
    pub classification: MigrationClassification,
    pub previous_calibration: Option<HardwareTier>,
    pub backup_bytes: Vec<u8>,
    pub preserved_pins: BTreeSet<String>,
    pub inherited_keys: BTreeSet<String>,
    pub ambiguities: Vec<String>,
    pub assumptions: Vec<String>,
    pub migrated_sparse: SparseConfig,
    pub resolved: ResolvedConfig,
}

fn resolve_migration(
    input: &SparseConfig,
    defaults: &NeonConfig,
) -> Result<ResolvedConfig, ConfigError> {
    let mut resolved = resolve_sparse(input, defaults)?;
    for trace in resolved.traces.values_mut() {
        trace.source = match trace.source {
            SettingSource::UserPin => SettingSource::MigratedPin,
            _ => SettingSource::MigratedInherited,
        };
    }
    Ok(resolved)
}

fn flatten_toml_leaves(value: &toml::Value) -> BTreeMap<String, toml::Value> {
    let mut out = BTreeMap::new();
    let Some(root) = value.as_table() else {
        return out;
    };
    for (section, section_val) in root {
        if section == "schema_version" {
            continue;
        }
        if let Some(tbl) = section_val.as_table() {
            for (k, v) in tbl {
                out.insert(format!("{section}.{k}"), v.clone());
            }
        }
    }
    out
}

/// Preview migrating a v1 (or already-v2) `neon.toml` into sparse schema v2 without
/// mutating any files on disk.
pub fn preview_v1_to_v2(
    raw_toml: &str,
    candidate_baselines: &[BaselineSnapshot],
    target_defaults: &NeonConfig,
) -> Result<MigrationPreview, ConfigError> {
    let backup_bytes = raw_toml.as_bytes().to_vec();
    let stripped = raw_toml.strip_prefix('\u{FEFF}').unwrap_or(raw_toml);
    let raw_value: toml::Value = toml::from_str(stripped)?;
    let parsed_sparse = SparseConfig::from_toml_str(raw_toml)?;
    let present_leaves = flatten_toml_leaves(&raw_value);

    let previous_calibration = parsed_sparse.hardware.calibrated_tier;
    if parsed_sparse.schema_version == SPARSE_SCHEMA_VERSION {
        let resolved = resolve_sparse(&parsed_sparse, target_defaults)?;
        let preserved_pins = present_leaves.keys().cloned().collect();
        let all_keys: BTreeSet<String> = SETTINGS_DESCRIPTORS
            .iter()
            .map(|d| d.key.to_string())
            .collect();
        let inherited_keys = all_keys.difference(&preserved_pins).cloned().collect();
        return Ok(MigrationPreview {
            classification: MigrationClassification::AlreadyV2,
            previous_calibration,
            backup_bytes,
            preserved_pins,
            inherited_keys,
            ambiguities: Vec::new(),
            assumptions: Vec::new(),
            migrated_sparse: parsed_sparse,
            resolved,
        });
    }

    // The caller supplies only authenticated candidate writer snapshots.
    let baseline_maps = candidate_baselines
        .iter()
        .map(|b| {
            let v: toml::Value = toml::from_str(&b.generated_toml)?;
            Ok::<_, ConfigError>((b.id, flatten_toml_leaves(&v)))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let generated = !baseline_maps.is_empty()
        && baseline_maps
            .iter()
            .all(|(_, m)| !m.is_empty() && m.keys().all(|k| present_leaves.contains_key(k)));
    if !generated {
        let mut migrated = parsed_sparse;
        migrated.hardware.calibrated_tier = None;
        migrated.schema_version = SPARSE_SCHEMA_VERSION;
        let preserved_pins: BTreeSet<String> = present_leaves
            .keys()
            .filter(|k| k.as_str() != "hardware.calibrated_tier")
            .cloned()
            .collect();
        let all_keys: BTreeSet<String> = SETTINGS_DESCRIPTORS
            .iter()
            .map(|d| d.key.to_string())
            .collect();
        let inherited_keys = all_keys.difference(&preserved_pins).cloned().collect();
        let resolved = resolve_migration(&migrated, target_defaults)?;
        return Ok(MigrationPreview {
            classification: if candidate_baselines.is_empty() {
                MigrationClassification::UnknownWriter
            } else {
                MigrationClassification::HandwrittenSparseV1
            },
            previous_calibration,
            backup_bytes,
            preserved_pins,
            inherited_keys,
            ambiguities: if candidate_baselines.is_empty() {
                vec!["Unknown writer. Existing choices preserved.".into()]
            } else {
                Vec::new()
            },
            assumptions: Vec::new(),
            migrated_sparse: migrated,
            resolved,
        });
    }

    let mut preserved_pins = BTreeSet::new();
    let mut inherited_keys = BTreeSet::new();
    let mut ambiguities = Vec::new();
    let mut assumptions = Vec::new();
    let mut out_table = toml::map::Map::new();
    out_table.insert(
        "schema_version".to_string(),
        toml::Value::Integer(i64::from(SPARSE_SCHEMA_VERSION)),
    );

    let multi = baseline_maps.len() > 1;
    for (leaf_key, user_val) in &present_leaves {
        // Machine-owned calibrated_tier moves out of user pins during v1->v2 migration.
        if leaf_key == "hardware.calibrated_tier" {
            inherited_keys.insert(leaf_key.clone());
            assumptions
                .push("hardware.calibrated_tier moved to machine calibration state".to_string());
            continue;
        }
        let baseline_vals: Vec<&toml::Value> = baseline_maps
            .iter()
            .filter_map(|(_, m)| m.get(leaf_key))
            .collect();
        let all_baselines_agree = baseline_vals.len() == baseline_maps.len()
            && baseline_vals.iter().all(|v| *v == baseline_vals[0]);
        if all_baselines_agree && baseline_vals[0] == user_val {
            inherited_keys.insert(leaf_key.clone());
            if !multi {
                assumptions.push(format!(
                    "{leaf_key} matched baseline {} and will inherit release defaults",
                    baseline_maps[0].0
                ));
            }
        } else {
            if multi && !all_baselines_agree && baseline_vals.contains(&user_val) {
                ambiguities.push(format!(
                    "{leaf_key} matches some candidate baselines but not all; preserved as explicit pin"
                ));
            }
            preserved_pins.insert(leaf_key.clone());
            let mut parts = leaf_key.splitn(2, '.');
            if let (Some(sec), Some(field)) = (parts.next(), parts.next()) {
                let sec_tbl = out_table
                    .entry(sec.to_string())
                    .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
                if let Some(t) = sec_tbl.as_table_mut() {
                    t.insert(field.to_string(), user_val.clone());
                }
            }
        }
    }

    inherited_keys.extend(
        SETTINGS_DESCRIPTORS
            .iter()
            .filter(|d| !preserved_pins.contains(d.key))
            .map(|d| d.key.to_owned()),
    );
    let migrated_str = toml::to_string_pretty(&toml::Value::Table(out_table))?;
    let migrated_sparse = SparseConfig::from_toml_str(&migrated_str)?;
    let resolved = resolve_migration(&migrated_sparse, target_defaults)?;
    let classification = if multi && !ambiguities.is_empty() {
        MigrationClassification::AmbiguousMultiBaseline
    } else {
        MigrationClassification::KnownGeneratedBaseline
    };

    Ok(MigrationPreview {
        classification,
        previous_calibration,
        backup_bytes,
        preserved_pins,
        inherited_keys,
        ambiguities,
        assumptions,
        migrated_sparse,
        resolved,
    })
}

pub fn set_toml_leaf(
    raw: &str,
    section: &str,
    key: &str,
    value: &str,
) -> Result<String, ConfigError> {
    edit_leaf(raw, section, key, Some(value))
}

pub fn reset_toml_leaf(raw: &str, section: &str, key: &str) -> Result<String, ConfigError> {
    edit_leaf(raw, section, key, None)
}

fn edit_leaf(
    raw: &str,
    section: &str,
    key: &str,
    value: Option<&str>,
) -> Result<String, ConfigError> {
    let invalid = || ConfigError::InvalidEdit;
    if !SETTINGS_DESCRIPTORS
        .iter()
        .any(|d| d.section == section && d.field == key)
    {
        return Err(invalid());
    }
    SparseConfig::from_toml_str(raw)?;
    let body = raw.trim_start_matches('\u{feff}');
    let prefix = &raw[..raw.len() - body.len()];
    let doc = toml_edit::Document::parse(body).map_err(|_| invalid())?;
    let table = doc.get(section);
    let item = table.and_then(|t| t.get(key));
    let mut expected: toml::Value = toml::from_str(body)?;
    let mut edited = body.to_owned();
    let eol = if body.contains("\r\n") { "\r\n" } else { "\n" };
    if let Some(val) = value {
        let value = val.parse::<toml_edit::Value>().map_err(|_| invalid())?;
        let parsed: toml::Value = toml::from_str(&format!("v={value}"))?;
        expected
            .as_table_mut()
            .ok_or_else(invalid)?
            .entry(section)
            .or_insert_with(|| toml::Value::Table(Default::default()))
            .as_table_mut()
            .ok_or_else(invalid)?
            .insert(key.to_owned(), parsed["v"].clone());
        if let Some(item) = item {
            edited.replace_range(item.span().ok_or_else(invalid)?, val);
        } else if let Some(inline) = table.and_then(|t| t.as_inline_table()) {
            let mut updated = inline.clone();
            updated.insert(key, value);
            edited.replace_range(inline.span().ok_or_else(invalid)?, &updated.to_string());
        } else if let Some(t) = table.and_then(|t| t.as_table()).filter(|t| !t.is_dotted()) {
            let pos = t.span().ok_or_else(invalid)?.start;
            let insert = body[pos..].find('\n').map(|i| pos + i + 1);
            if let Some(i) = insert {
                edited.insert_str(i, &format!("{key} = {val}{eol}"));
            } else {
                edited.push_str(&format!("{eol}{key} = {val}"));
            }
        } else {
            edited.insert_str(0, &format!("{section}.{key} = {val}{eol}"));
        }
    } else if let Some(item) = item {
        expected[section]
            .as_table_mut()
            .ok_or_else(invalid)?
            .remove(key);
        if let Some(inline) = table.and_then(|t| t.as_inline_table()) {
            let mut updated = inline.clone();
            updated.remove(key);
            edited.replace_range(inline.span().ok_or_else(invalid)?, &updated.to_string());
        } else {
            let span = item.span().ok_or_else(invalid)?;
            let start = body[..span.start].rfind('\n').map_or(0, |i| i + 1);
            edited.replace_range(start..span.end, "");
        }
    } else {
        return Ok(raw.to_owned());
    }
    let result = SparseConfig::from_toml_str(&edited)?;
    resolve_sparse(&result, &NeonConfig::default())?;
    let actual: toml::Value = toml::from_str(&edited)?;
    if actual.get("schema_version") != expected.get("schema_version")
        || flatten_toml_leaves(&actual) != flatten_toml_leaves(&expected)
    {
        return Err(invalid());
    }
    Ok(format!("{prefix}{edited}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingDescriptor {
    pub key: &'static str,
    pub section: &'static str,
    pub field: &'static str,
    pub summary: &'static str,
    pub accepted_values: &'static str,
    pub scope: &'static str,
    pub restart_behavior: &'static str,
}

pub const SETTINGS_DESCRIPTORS: &[SettingDescriptor] = &[
    SettingDescriptor {
        key: "hardware.tier",
        section: "hardware",
        field: "tier",
        summary: "Quality tier strategy or fixed override",
        accepted_values: "auto | lite | balanced | high",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "hardware.calibrated_tier",
        section: "hardware",
        field: "calibrated_tier",
        summary: "Legacy calibrated tier (moves to machine state in schema 2)",
        accepted_values: "purist | lite | balanced | high",
        scope: "device",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "hardware.battery_guard",
        section: "hardware",
        field: "battery_guard",
        summary: "Strict saver: cap at Lite and suspend smoothing on battery",
        accepted_values: "true | false",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "hardware.drop_governor",
        section: "hardware",
        field: "drop_governor",
        summary: "Step down quality tier on sustained frame drops",
        accepted_values: "true | false",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "video.shader_mode",
        section: "video",
        field: "shader_mode",
        summary: "Upscaling and restoration shader selection policy",
        accepted_values: "auto | purist | anime | cinema",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "video.deband_mode",
        section: "video",
        field: "deband_mode",
        summary: "Enable by default outside Purist; toggle per file. Legacy auto means off.",
        accepted_values: "on | off",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "video.smooth_pans",
        section: "video",
        field: "smooth_pans",
        summary: "Enable display-resample temporal interpolation",
        accepted_values: "true | false",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "video.icc_auto",
        section: "video",
        field: "icc_auto",
        summary: "Enable automatic display ICC color profile lookup",
        accepted_values: "true | false",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "audio.acoustics",
        section: "audio",
        field: "acoustics",
        summary: "Default audio processing profile",
        accepted_values: "reference | night | headphones",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "audio.alang",
        section: "audio",
        field: "alang",
        summary: "Preferred audio language priority order",
        accepted_values: "array of ISO language tags",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "audio.default_volume",
        section: "audio",
        field: "default_volume",
        summary: "Initial playback volume percentage",
        accepted_values: "0..=200",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "subtitles.slang",
        section: "subtitles",
        field: "slang",
        summary: "Preferred subtitle language priority order",
        accepted_values: "array of ISO language tags",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "subtitles.smart_subs",
        section: "subtitles",
        field: "smart_subs",
        summary: "Enable automatic role-aware subtitle selection",
        accepted_values: "true | false",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "subtitles.always_dialogue",
        section: "subtitles",
        field: "always_dialogue",
        summary: "Select full dialogue in Primary even when subtitle and speech languages match",
        accepted_values: "true | false",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "subtitles.prefer_accessibility",
        section: "subtitles",
        field: "prefer_accessibility",
        summary: "Prefer accessibility cues among eligible captions",
        accepted_values: "true | false",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "subtitles.allow_translation_second",
        section: "subtitles",
        field: "allow_translation_second",
        summary: "Allow full translations as a secondary track when explicitly requested",
        accepted_values: "true | false",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "subtitles.dubtitles_only",
        section: "subtitles",
        field: "dubtitles_only",
        summary: "Require explicit dub wording for automatic secondary captions",
        accepted_values: "true | false",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "subtitles.default_mode",
        section: "subtitles",
        field: "default_mode",
        summary: "Default subtitle presentation mode",
        accepted_values: "primary | dual | off",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "subtitles.secondary_position",
        section: "subtitles",
        field: "secondary_position",
        summary: "Placement of the secondary subtitle slot",
        accepted_values: "bottom | top",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "subtitles.font",
        section: "subtitles",
        field: "font",
        summary: "Fallback font family for plain-text subtitles",
        accepted_values: "font family name",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "subtitles.font_size",
        section: "subtitles",
        field: "font_size",
        summary: "Base subtitle font size",
        accepted_values: "12..=120",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "cache.enabled",
        section: "cache",
        field: "enabled",
        summary: "Enable adaptive network demuxer caching",
        accepted_values: "true | false",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "cache.network_only",
        section: "cache",
        field: "network_only",
        summary: "Restrict adaptive cache sizing to network streams",
        accepted_values: "true | false",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "cache.disk_buffer",
        section: "cache",
        field: "disk_buffer",
        summary: "Use bounded temporary disk storage for compatible direct streams",
        accepted_values: "true | false",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "cache.ram_override_mib",
        section: "cache",
        field: "ram_override_mib",
        summary: "Used to calculate cache limits; 0 uses detected RAM.",
        accepted_values: "u64 MiB (0 = auto)",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "skip.enabled",
        section: "skip",
        field: "enabled",
        summary: "Enable chapter and segment skip detection",
        accepted_values: "true | false",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "skip.aniskip",
        section: "skip",
        field: "aniskip",
        summary: "Allow online skip lookups (AniList, AniSkip and SkipDB)",
        accepted_values: "true | false",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "skip.auto_skip",
        section: "skip",
        field: "auto_skip",
        summary: "Automatically skip detected opening/ending segments",
        accepted_values: "true | false",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "ui.accent_color",
        section: "ui",
        field: "accent_color",
        summary: "Accent color for Neon UI highlights",
        accepted_values: "#RRGGBB hex",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "ui.idle_hub",
        section: "ui",
        field: "idle_hub",
        summary: "Show Neon idle hub when no media is loaded",
        accepted_values: "true | false",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "ui.hub_history",
        section: "ui",
        field: "hub_history",
        summary: "Remember local playback positions",
        accepted_values: "true | false",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "ui.show_recent",
        section: "ui",
        field: "show_recent",
        summary: "Display recent items inside the idle hub",
        accepted_values: "true | false",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "ui.render_hud",
        section: "ui",
        field: "render_hud",
        summary: "Show picture and telemetry HUD on startup",
        accepted_values: "true | false",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "input.preset",
        section: "input",
        field: "preset",
        summary: "Mouse and keyboard binding preset",
        accepted_values: "default | potplayer",
        scope: "global",
        restart_behavior: "restart_required",
    },
    SettingDescriptor {
        key: "updates.channel",
        section: "updates",
        field: "channel",
        summary: "Release channel subscription",
        accepted_values: "stable | beta",
        scope: "global",
        restart_behavior: "next_update",
    },
];

/// Renders a read-only commented settings reference from the exact typed defaults
/// and `SETTINGS_DESCRIPTORS`.
pub fn render_settings_reference(defaults: &NeonConfig) -> String {
    let val = toml::Value::try_from(defaults).expect("serialize defaults");
    let leaves = flatten_toml_leaves(&val);
    let mut out = String::from(
        "# Neon Settings Reference (read-only)\n\
         # Add only the keys you want to pin to your sparse neon.toml.\n",
    );
    let mut current_section = "";
    for desc in SETTINGS_DESCRIPTORS {
        if desc.scope == "device" {
            continue;
        }
        if desc.section != current_section {
            current_section = desc.section;
            out.push_str(&format!("\n# [{}]\n", desc.section));
        }
        let default_repr = leaves
            .get(desc.key)
            .map_or_else(|| "<missing>".to_string(), ToString::to_string);
        out.push_str(&format!(
            "# {} (values: {}; scope: {}; applies: {})\n# {} = {}\n",
            desc.summary,
            desc.accepted_values,
            desc.scope,
            desc.restart_behavior,
            desc.field,
            default_repr
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release_a_defaults() -> NeonConfig {
        let mut cfg = NeonConfig::default();
        cfg.subtitles.font_size = 40;
        cfg.ui.accent_color = "#FF8232".to_string();
        cfg
    }

    fn release_b_defaults() -> NeonConfig {
        let mut cfg = NeonConfig::default();
        cfg.subtitles.font_size = 42;
        cfg.ui.accent_color = "#7AA2F7".to_string();
        cfg
    }

    #[test]
    fn legacy_deband_auto_is_an_explicit_off_pin_not_a_third_mode() {
        let defaults = NeonConfig::default();
        assert_eq!(defaults.video.deband_mode, DebandMode::Off);
        for raw in [
            "schema_version=2\n[video]\ndeband_mode='auto' # legacy pin\n",
            "\u{feff}schema_version=1\n[video]\ndeband_mode='auto' # legacy pin\n",
            "[video]\ndeband_mode='auto' # legacy pin\n",
        ] {
            let sparse = SparseConfig::from_toml_str(raw).unwrap();
            let resolved = resolve_sparse(&sparse, &defaults).unwrap();
            let trace = &resolved.traces["video.deband_mode"];
            assert_eq!(trace.effective, "\"off\"");
            assert_eq!(trace.release_default, "\"off\"");
            assert_eq!(trace.source, SettingSource::UserPin);
            assert_eq!(resolved.effective, defaults);
            let mut changed_defaults = defaults.clone();
            changed_defaults.video.deband_mode = DebandMode::On;
            assert_eq!(
                resolve_sparse(&sparse, &changed_defaults)
                    .unwrap()
                    .effective
                    .video
                    .deband_mode,
                DebandMode::Off
            );
            assert!(portable(raw).unwrap().contains("deband_mode = \"off\""));
            assert!(
                sparse
                    .to_toml_string()
                    .unwrap()
                    .contains("deband_mode = \"off\"")
            );
            let edited = set_toml_leaf(raw, "audio", "default_volume", "55").unwrap();
            assert!(edited.contains("deband_mode='auto' # legacy pin"));
            assert_eq!(edited.starts_with('\u{feff}'), raw.starts_with('\u{feff}'));
            let migrated = preview_v1_to_v2(raw, &[], &defaults).unwrap();
            assert!(migrated.preserved_pins.contains("video.deband_mode"));
            assert_eq!(migrated.backup_bytes, raw.as_bytes());
            assert!(
                migrated
                    .migrated_sparse
                    .to_toml_string()
                    .unwrap()
                    .contains("deband_mode = \"off\"")
            );
        }
        let desc = SETTINGS_DESCRIPTORS
            .iter()
            .find(|d| d.key == "video.deband_mode")
            .unwrap();
        assert_eq!(desc.accepted_values, "on | off");
        assert!(NeonConfig::from_toml_str("[video]\ndeband_mode='automatic'").is_err());
    }

    #[test]
    fn settings_reference_covers_every_config_field_without_drift() {
        let defaults = NeonConfig::default();
        let val = toml::Value::try_from(&defaults).unwrap();
        let struct_keys: BTreeSet<String> = flatten_toml_leaves(&val).into_keys().collect();
        let desc_keys: BTreeSet<String> = SETTINGS_DESCRIPTORS
            .iter()
            .map(|d| d.key.to_string())
            .collect();
        assert_eq!(
            struct_keys, desc_keys,
            "every NeonConfig field must have a SettingDescriptor in SETTINGS_DESCRIPTORS"
        );
        let rendered = render_settings_reference(&defaults);
        assert!(rendered.contains("# font_size = 40"));
        assert!(rendered.contains("# accent_color = \"#FF8232\""));
    }

    #[test]
    fn persisted_player_settings_require_player_restart() {
        for descriptor in SETTINGS_DESCRIPTORS {
            assert_eq!(
                descriptor.restart_behavior,
                if descriptor.key == "updates.channel" {
                    "next_update"
                } else {
                    "restart_required"
                },
                "incorrect effective restart behavior for {}",
                descriptor.key
            );
        }
    }

    #[test]
    fn u01_empty_sparse_inherits_target_defaults_identically_to_clean_install() {
        let b = release_b_defaults();
        let sparse = SparseConfig::from_toml_str("schema_version = 2\n").unwrap();
        let resolved = resolve_sparse(&sparse, &b).unwrap();
        assert_eq!(resolved.effective.subtitles.font_size, 42);
        assert_eq!(resolved.effective.ui.accent_color, "#7AA2F7");
        assert_eq!(resolved.effective, b);
        assert_eq!(
            resolved.explain("subtitles.font_size").as_deref(),
            Some("42 · release default · follows updates")
        );
    }

    #[test]
    fn u02_explicit_pin_equal_to_old_default_survives_and_reset_restores_inheritance() {
        let b = release_b_defaults();
        let raw = "schema_version = 2\n\n[subtitles]\nfont_size = 40\n";
        let sparse = SparseConfig::from_toml_str(raw).unwrap();
        let resolved = resolve_sparse(&sparse, &b).unwrap();
        assert_eq!(resolved.effective.subtitles.font_size, 40);
        assert_eq!(resolved.effective.ui.accent_color, "#7AA2F7");
        assert_eq!(
            resolved.explain("subtitles.font_size").as_deref(),
            Some("40 · set in neon.toml · release offers 42")
        );

        let after_reset = reset_toml_leaf(raw, "subtitles", "font_size").unwrap();
        let sparse_after = SparseConfig::from_toml_str(&after_reset).unwrap();
        let resolved_after = resolve_sparse(&sparse_after, &b).unwrap();
        assert_eq!(resolved_after.effective.subtitles.font_size, 42);
    }

    #[test]
    fn u03_and_x01_lossless_edit_preserves_bom_crlf_comments_and_unrelated_lines() {
        let raw = "\u{FEFF}# User header comment\r\nschema_version = 2\r\n\r\n[subtitles]\r\nfont_size = 46 # keep my note\r\ndefault_mode = \"primary\"\r\n\r\n[ui]\r\naccent_color = \"#112233\" # custom\r\n";
        let edited = set_toml_leaf(raw, "subtitles", "default_mode", "\"dual\"").unwrap();
        assert!(edited.starts_with('\u{FEFF}'), "UTF-8 BOM preserved");
        assert!(edited.contains("\r\n"), "CRLF preserved");
        assert!(!edited.replace("\r\n", "").contains('\n'), "no stray LF");
        assert!(edited.contains("# User header comment\r\n"));
        assert!(edited.contains("font_size = 46 # keep my note\r\n"));
        assert!(edited.contains("default_mode = \"dual\"\r\n"));
        assert!(edited.contains("accent_color = \"#112233\" # custom\r\n"));

        // Updating font_size preserves its own trailing comment.
        let edited2 = set_toml_leaf(&edited, "subtitles", "font_size", "48").unwrap();
        assert!(edited2.contains("font_size = 48 # keep my note\r\n"));
    }

    #[test]
    fn u04_known_generated_v1_baseline_inherits_target_default_with_backup_and_assumption() {
        let a = release_a_defaults();
        let b = release_b_defaults();
        let raw_v1 = a.to_toml_string().unwrap();
        let preview = preview_v1_to_v2(
            &raw_v1,
            &[BaselineSnapshot {
                id: "v0.1.0-A",
                generated_toml: a.to_toml_string().unwrap(),
            }],
            &b,
        )
        .unwrap();
        assert_eq!(
            preview.classification,
            MigrationClassification::KnownGeneratedBaseline
        );
        assert_eq!(preview.backup_bytes, raw_v1.as_bytes());
        assert_eq!(preview.resolved.effective.subtitles.font_size, 42);
        assert!(preview.inherited_keys.contains("subtitles.font_size"));
        assert!(
            preview
                .assumptions
                .iter()
                .any(|s| s.contains("subtitles.font_size"))
        );
    }

    #[test]
    fn u05_handwritten_sparse_v1_preserves_explicit_entry() {
        let a = release_a_defaults();
        let b = release_b_defaults();
        let raw = "schema_version = 1\n\n[subtitles]\nfont_size = 40\n";
        let preview = preview_v1_to_v2(
            raw,
            &[BaselineSnapshot {
                id: "v0.1.0-A",
                generated_toml: a.to_toml_string().unwrap(),
            }],
            &b,
        )
        .unwrap();
        assert_eq!(
            preview.classification,
            MigrationClassification::HandwrittenSparseV1
        );
        assert!(preview.preserved_pins.contains("subtitles.font_size"));
        assert_eq!(preview.resolved.effective.subtitles.font_size, 40);
        // Absent accent_color still inherits B's default.
        assert_eq!(preview.resolved.effective.ui.accent_color, "#7AA2F7");
    }

    #[test]
    fn u06_ambiguous_multi_baseline_preserves_uncertain_leaf_and_reports_ambiguity() {
        let a = release_a_defaults();
        let mut alt = release_a_defaults();
        alt.subtitles.font_size = 38;
        let b = release_b_defaults();
        let raw_v1 = a.to_toml_string().unwrap();
        let preview = preview_v1_to_v2(
            &raw_v1,
            &[
                BaselineSnapshot {
                    id: "v0.1.0-A",
                    generated_toml: a.to_toml_string().unwrap(),
                },
                BaselineSnapshot {
                    id: "v0.1.0-alt",
                    generated_toml: alt.to_toml_string().unwrap(),
                },
            ],
            &b,
        )
        .unwrap();
        assert_eq!(
            preview.classification,
            MigrationClassification::AmbiguousMultiBaseline
        );
        assert!(preview.preserved_pins.contains("subtitles.font_size"));
        assert_eq!(preview.resolved.effective.subtitles.font_size, 40);
        assert!(
            preview
                .ambiguities
                .iter()
                .any(|s| s.contains("subtitles.font_size"))
        );
    }

    #[test]
    fn u12_corrupt_toml_and_future_schema_fail_before_mutation() {
        let b = release_b_defaults();
        let corrupt = "schema_version = 2\n[subtitles\nfont_size = 40\n";
        assert!(SparseConfig::from_toml_str(corrupt).is_err());
        assert!(set_toml_leaf(corrupt, "subtitles", "font_size", "42").is_err());
        assert!(preview_v1_to_v2(corrupt, &[], &b).is_err());

        let future = "schema_version = 99\n";
        assert!(matches!(
            SparseConfig::from_toml_str(future),
            Err(ConfigError::UnsupportedSchema(99))
        ));
        assert!(matches!(
            set_toml_leaf(future, "subtitles", "font_size", "42"),
            Err(ConfigError::UnsupportedSchema(99))
        ));
    }

    #[test]
    fn u19_beta_channel_and_explicit_empty_slang_survive_stable_default_change() {
        let mut b = release_b_defaults();
        b.subtitles.slang = vec!["en".to_string(), "ja".to_string()];
        let raw =
            "schema_version = 2\n\n[subtitles]\nslang = []\n\n[updates]\nchannel = \"beta\"\n";
        let sparse = SparseConfig::from_toml_str(raw).unwrap();
        let resolved = resolve_sparse(&sparse, &b).unwrap();
        assert_eq!(resolved.effective.updates.channel, UpdateChannel::Beta);
        assert!(resolved.effective.subtitles.slang.is_empty());
        assert_eq!(
            resolved.traces["subtitles.slang"].source,
            SettingSource::UserPin
        );
    }
}

#[cfg(test)]
mod edit_regressions {
    use super::*;

    #[test]
    fn preserve_unrelated_bytes() {
        for raw in [
            "schema_version=2\r\n[subtitles]\n'font_size' = 45 # note",
            "schema_version=2\nsubtitles.font_size=45",
            "schema_version=2\nsubtitles = {font_size = 45, slang=['en']}",
        ] {
            let edited = set_toml_leaf(raw, "subtitles", "font_size", "46").unwrap();
            assert_eq!(edited, raw.replace("45", "46"));
            let reset = reset_toml_leaf(&edited, "subtitles", "font_size").unwrap();
            assert_eq!(
                SparseConfig::from_toml_str(&reset)
                    .unwrap()
                    .subtitles
                    .font_size,
                None
            );
        }
    }

    #[test]
    fn multiline_and_invalid_edits() {
        let raw = "schema_version=2\n[subtitles]\nslang = [\n'en',\n'ja'\n] # keep";
        assert!(
            set_toml_leaf(raw, "subtitles", "slang", "[]")
                .unwrap()
                .ends_with("[] # keep")
        );
        assert!(set_toml_leaf(raw, "subtitles", "font_size", "42\ndefault_mode='off'").is_err());
        assert!(set_toml_leaf(raw, "subtitles", "font_size", "999").is_err());
    }
}

#[test]
fn older_writer_missing_new_fields() {
    let mut old = NeonConfig::default();
    old.subtitles.font_size = 40;
    let mut new = old.clone();
    new.subtitles.font_size = 42;
    let mut doc = toml::Value::try_from(&old).unwrap();
    doc["ui"].as_table_mut().unwrap().remove("accent_color");
    let raw = toml::to_string(&doc).unwrap();
    let baseline = BaselineSnapshot {
        id: "older",
        generated_toml: raw.clone(),
    };
    let preview = preview_v1_to_v2(&raw, &[baseline], &new).unwrap();
    assert_eq!(preview.resolved.effective.subtitles.font_size, 42);
    assert!(preview.inherited_keys.contains("ui.accent_color"));
    assert_eq!(preview.migrated_sparse.hardware.calibrated_tier, None);
}

#[test]
fn unknown_writer_keeps_pins_and_separates_calibration() {
    let raw = "[hardware]\ncalibrated_tier='high'\n[subtitles]\nfont_size=47";
    let p = preview_v1_to_v2(raw, &[], &NeonConfig::default()).unwrap();
    assert_eq!(p.classification, MigrationClassification::UnknownWriter);
    assert_eq!(p.previous_calibration, Some(HardwareTier::High));
    assert_eq!(p.migrated_sparse.hardware.calibrated_tier, None);
    assert_eq!(
        p.resolved.traces["subtitles.font_size"].source,
        SettingSource::MigratedPin
    );
    assert_eq!(p.resolved.effective.subtitles.font_size, 47);
}

#[test]
fn insert_reset_and_reapply() {
    for raw in [
        "schema_version=2\n",
        "schema_version=2\n[subtitles] # heading\nslang=['en']",
        "schema_version=2\nsubtitles={slang=['en']}",
        "schema_version=2\nsubtitles.slang=['en']",
    ] {
        let edited = set_toml_leaf(raw, "subtitles", "font_size", "44").unwrap();
        assert_eq!(
            set_toml_leaf(&edited, "subtitles", "font_size", "44").unwrap(),
            edited
        );
        let reset = reset_toml_leaf(&edited, "subtitles", "font_size").unwrap();
        assert_eq!(
            reset_toml_leaf(&reset, "subtitles", "font_size").unwrap(),
            reset
        );
        assert_eq!(
            SparseConfig::from_toml_str(&reset)
                .unwrap()
                .subtitles
                .font_size,
            None
        );
    }
}

pub fn portable(raw: &str) -> Result<String, ConfigError> {
    let mut value: toml::Value = toml::from_str(raw.trim_start_matches('\u{feff}'))?;
    let parsed = SparseConfig::from_toml_str(raw)?;
    if let (Some(mode), Some(video)) = (
        parsed.video.deband_mode,
        value.get_mut("video").and_then(toml::Value::as_table_mut),
    ) {
        video.insert("deband_mode".into(), toml::Value::try_from(mode)?);
    }
    if let Some(hw) = value
        .get_mut("hardware")
        .and_then(toml::Value::as_table_mut)
    {
        hw.remove("calibrated_tier");
    }
    value
        .as_table_mut()
        .ok_or(ConfigError::InvalidEdit)?
        .insert(
            "schema_version".into(),
            toml::Value::Integer(i64::from(SPARSE_SCHEMA_VERSION)),
        );
    let out = toml::to_string_pretty(&value)?;
    NeonConfig::from_toml_str(&out)?;
    Ok(out)
}
