use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_FILE_MOMENTS: usize = 64;
pub const MAX_TOTAL_MOMENTS: usize = 1024;
pub const MAX_STORE_BYTES: u64 = 1024 * 1024;
pub const MAX_DURATION_MS: u64 = 7 * 24 * 60 * 60 * 1000;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Moment {
    pub id: String,
    pub time_ms: u64,
    pub label: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MediaMoments {
    pub key: String,
    pub items: Vec<Moment>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MomentStore {
    pub version: u8,
    pub media: Vec<MediaMoments>,
}

fn valid_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn valid_label(value: &str) -> bool {
    value.chars().count() <= 80
        && value.trim() == value
        && !value.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

impl MomentStore {
    pub fn empty() -> Self {
        Self {
            version: 1,
            media: Vec::new(),
        }
    }

    pub fn count(&self) -> usize {
        self.media.iter().map(|media| media.items.len()).sum()
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if self.version != 1 || self.media.len() > MAX_TOTAL_MOMENTS {
            return Err("Invalid saved moments");
        }
        let mut keys = BTreeSet::new();
        let mut ids = BTreeSet::new();
        let mut total = 0;
        for media in &self.media {
            if !valid_hex(&media.key, 64)
                || !keys.insert(&media.key)
                || media.items.is_empty()
                || media.items.len() > MAX_FILE_MOMENTS
            {
                return Err("Invalid saved moments");
            }
            total += media.items.len();
            for moment in &media.items {
                if !valid_hex(&moment.id, 32)
                    || !ids.insert(&moment.id)
                    || moment.time_ms >= MAX_DURATION_MS
                    || !valid_label(&moment.label)
                {
                    return Err("Invalid saved moments");
                }
            }
        }
        if total > MAX_TOTAL_MOMENTS {
            return Err("Invalid saved moments");
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct MomentRepair {
    pub store: MomentStore,
    pub discarded_records: usize,
    pub discarded_groups: usize,
}

pub fn repair_moments(bytes: &[u8]) -> Result<MomentRepair, &'static str> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| "Saved moments JSON is incomplete or invalid")?;
    let root = value.as_object().ok_or("Invalid saved moments document")?;
    if root.len() != 2 || root.get("version").and_then(serde_json::Value::as_u64) != Some(1) {
        return Err("Unrecognized saved moments format");
    }
    let groups = root
        .get("media")
        .and_then(serde_json::Value::as_array)
        .ok_or("Invalid saved moments document")?;
    let mut media = BTreeMap::<String, Vec<Moment>>::new();
    let mut ids = BTreeSet::new();
    let mut total = 0;
    let mut discarded_records = 0;
    let mut discarded_groups = 0;
    for group in groups {
        let records = group.get("items").and_then(serde_json::Value::as_array);
        let key = group
            .get("key")
            .and_then(serde_json::Value::as_str)
            .filter(|key| valid_hex(key, 64));
        let (Some(key), Some(records)) = (key, records) else {
            discarded_groups += 1;
            discarded_records += records.map_or(0, Vec::len);
            continue;
        };
        if !group.as_object().is_some_and(|object| object.len() == 2) {
            discarded_groups += 1;
            discarded_records += records.len();
            continue;
        }
        let items = media.entry(key.to_owned()).or_default();
        for value in records {
            let candidate = serde_json::from_value::<Moment>(value.clone()).ok();
            let Some(moment) = candidate.filter(|moment| {
                valid_hex(&moment.id, 32)
                    && moment.time_ms < MAX_DURATION_MS
                    && valid_label(&moment.label)
                    && !ids.contains(&moment.id)
                    && items.len() < MAX_FILE_MOMENTS
                    && total < MAX_TOTAL_MOMENTS
            }) else {
                discarded_records += 1;
                continue;
            };
            ids.insert(moment.id.clone());
            items.push(moment);
            total += 1;
        }
    }
    let store = MomentStore {
        version: 1,
        media: media
            .into_iter()
            .filter(|(_, items)| !items.is_empty())
            .map(|(key, mut items)| {
                items.sort_by_key(|item| (item.time_ms, item.id.clone()));
                MediaMoments { key, items }
            })
            .collect(),
    };
    store.validate()?;
    Ok(MomentRepair {
        store,
        discarded_records,
        discarded_groups,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repair_preserves_valid_moments_and_does_not_guess_invalid_json() {
        let key = "a".repeat(64);
        let id = "b".repeat(32);
        let second = "c".repeat(32);
        let bytes = serde_json::to_vec(&serde_json::json!({
            "version": 1,
            "media": [
                {"key":key,"items":[
                    {"id":id,"time_ms":1500,"label":"Scene"},
                    {"id":"bad","time_ms":2000,"label":"bad"},
                    {"id":second,"time_ms":2500,"label":"Keep"}
                ]},
                {"key":key,"items":[{"id":id,"time_ms":1500,"label":"duplicate"}]},
                {"key":"bad","items":[{"id":"bad","time_ms":2000,"label":""}]}
            ]
        }))
        .unwrap();
        let repaired = repair_moments(&bytes).unwrap();
        assert_eq!(repaired.store.count(), 2);
        assert_eq!(repaired.discarded_records, 3);
        assert_eq!(repaired.discarded_groups, 1);
        assert_eq!(repaired.store.validate(), Ok(()));
        assert!(repair_moments(b"{").is_err());
        assert!(repair_moments(br#"{"version":2,"media":[]}"#).is_err());
    }
}
