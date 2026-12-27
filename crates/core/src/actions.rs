use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum ActionCategory {
    Playback,
    Subtitles,
    Audio,
    Picture,
    Navigation,
    Tools,
    Ui,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct ActionDescriptor {
    pub id: &'static str,
    pub script_message: &'static str,
    pub category: ActionCategory,
    pub label_key: &'static str,
    pub default_label: &'static str,
    pub default_binding: Option<&'static str>,
}

pub const BASE_ACTIONS: &[ActionDescriptor] = &[
    ActionDescriptor {
        id: "playback.stop_after",
        script_message: "neon-stop-after",
        category: ActionCategory::Playback,
        label_key: "action.playback.stop_after",
        default_label: "Stop after this video",
        default_binding: None,
    },
    ActionDescriptor {
        id: "playback.reload",
        script_message: "neon-reload-current",
        category: ActionCategory::Playback,
        label_key: "action.playback.reload",
        default_label: "Reload Current",
        default_binding: None,
    },
    ActionDescriptor {
        id: "ui.lock_controls",
        script_message: "neon-lock-controls",
        category: ActionCategory::Ui,
        label_key: "action.ui.lock_controls",
        default_label: "Lock Controls",
        default_binding: Some("Ctrl+Shift+l"),
    },
    ActionDescriptor {
        id: "playback.retry",
        script_message: "neon-retry",
        category: ActionCategory::Playback,
        label_key: "action.playback.retry",
        default_label: "Retry Stream",
        default_binding: Some("Ctrl+Shift+r"),
    },
    ActionDescriptor {
        id: "playback.skip_undo",
        script_message: "neon-skip-undo",
        category: ActionCategory::Playback,
        label_key: "action.playback.skip_undo",
        default_label: "Undo Skip",
        default_binding: Some("Ctrl+z"),
    },
    ActionDescriptor {
        id: "ui.primary_click",
        script_message: "neon-primary-click",
        category: ActionCategory::Ui,
        label_key: "action.ui.primary_click",
        default_label: "Primary Click",
        default_binding: Some("MBTN_LEFT"),
    },
    ActionDescriptor {
        id: "ui.primary_double",
        script_message: "neon-primary-double",
        category: ActionCategory::Ui,
        label_key: "action.ui.primary_double",
        default_label: "Toggle Fullscreen",
        default_binding: Some("MBTN_LEFT_DBL"),
    },
    ActionDescriptor {
        id: "ui.menu_open",
        script_message: "neon-menu-open-here",
        category: ActionCategory::Ui,
        label_key: "action.ui.menu_open",
        default_label: "Open Context Menu",
        default_binding: Some("MBTN_RIGHT"),
    },
    ActionDescriptor {
        id: "ui.hud_toggle",
        script_message: "neon-hud-toggle",
        category: ActionCategory::Ui,
        label_key: "action.ui.hud_toggle",
        default_label: "Toggle Picture HUD",
        default_binding: Some("Ctrl+i"),
    },
    ActionDescriptor {
        id: "playback.speed_toggle",
        script_message: "neon-speed-toggle",
        category: ActionCategory::Playback,
        label_key: "action.playback.speed_toggle",
        default_label: "Toggle Remembered Speed",
        default_binding: Some("z"),
    },
    ActionDescriptor {
        id: "playback.skip_accept",
        script_message: "neon-skip-accept",
        category: ActionCategory::Navigation,
        label_key: "action.playback.skip_accept",
        default_label: "Skip Segment",
        default_binding: Some("Tab"),
    },
    ActionDescriptor {
        id: "subtitles.select_track",
        script_message: "neon-select-sub",
        category: ActionCategory::Subtitles,
        label_key: "action.subtitles.select_track",
        default_label: "Select Subtitle Track",
        default_binding: None,
    },
    ActionDescriptor {
        id: "subtitles.mode_cycle",
        script_message: "neon-sub-mode-cycle",
        category: ActionCategory::Subtitles,
        label_key: "action.subtitles.mode_cycle",
        default_label: "Cycle Subtitle Mode",
        default_binding: Some("Ctrl+l"),
    },
    ActionDescriptor {
        id: "subtitles.search_toggle",
        script_message: "neon-sub-search-toggle",
        category: ActionCategory::Subtitles,
        label_key: "action.subtitles.search_toggle",
        default_label: "Search Subtitles",
        default_binding: Some("Ctrl+f"),
    },
    ActionDescriptor {
        id: "picture.deband_toggle",
        script_message: "neon-deband-toggle",
        category: ActionCategory::Picture,
        label_key: "action.picture.deband_toggle",
        default_label: "Toggle Deband",
        default_binding: Some("b"),
    },
    ActionDescriptor {
        id: "picture.ab_compare_hold",
        script_message: "neon-ab-compare-hold",
        category: ActionCategory::Picture,
        label_key: "action.picture.ab_compare_hold",
        default_label: "Hold Before/After Compare",
        default_binding: Some("\\"),
    },
    ActionDescriptor {
        id: "audio.set_acoustics",
        script_message: "neon-set-acoustics",
        category: ActionCategory::Audio,
        label_key: "action.audio.set_acoustics",
        default_label: "Set Acoustics Mode",
        default_binding: None,
    },
    ActionDescriptor {
        id: "tools.export_ab_clip",
        script_message: "neon-export-ab-clip",
        category: ActionCategory::Tools,
        label_key: "action.tools.export_ab_clip",
        default_label: "Export A-B Clip",
        default_binding: Some("Ctrl+Shift+c"),
    },
];

pub fn actions_for_preset(preset: crate::config::InputPreset) -> Vec<ActionDescriptor> {
    BASE_ACTIONS
        .iter()
        .copied()
        .map(|mut action| {
            if preset == crate::config::InputPreset::Potplayer && action.id == "ui.primary_double" {
                action.default_binding = Some("MBTN_RIGHT_DBL");
            }
            action
        })
        .collect()
}

pub fn find_action_by_id(id: &str) -> Option<&'static ActionDescriptor> {
    BASE_ACTIONS.iter().find(|action| action.id == id)
}

pub fn find_action_by_message(script_message: &str) -> Option<&'static ActionDescriptor> {
    BASE_ACTIONS
        .iter()
        .find(|action| action.script_message == script_message)
}

/// Extracts `{placeholder}` tokens from a translatable message template.
/// Returns `Err` if braces are unbalanced or a placeholder name is empty or non-identifier.
pub fn extract_placeholders(template: &str) -> Result<BTreeSet<String>, String> {
    let mut out = BTreeSet::new();
    let bytes = template.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'{' {
                    i += 2;
                    continue;
                }
                let start = i + 1;
                let mut end = start;
                while end < bytes.len() && bytes[end] != b'}' {
                    if bytes[end] == b'{' {
                        return Err(format!("nested '{{' in template: {template}"));
                    }
                    end += 1;
                }
                if end >= bytes.len() {
                    return Err(format!("unclosed '{{' in template: {template}"));
                }
                let name = &template[start..end];
                if name.is_empty()
                    || !name
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                {
                    return Err(format!("invalid placeholder '{{{name}}}' in: {template}"));
                }
                out.insert(name.to_string());
                i = end + 1;
            }
            b'}' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'}' {
                    i += 2;
                    continue;
                }
                return Err(format!("unmatched '}}' in template: {template}"));
            }
            _ => i += 1,
        }
    }
    Ok(out)
}

/// Verifies that a translated string preserves the exact placeholder set of its source template.
pub fn validate_translation_placeholders(source: &str, translated: &str) -> Result<(), String> {
    let expected = extract_placeholders(source)?;
    let actual = extract_placeholders(translated)?;
    if expected != actual {
        return Err(format!(
            "placeholder mismatch: expected {expected:?}, got {actual:?}"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_actions_have_unique_ids_messages_and_valid_labels() {
        let mut ids = BTreeSet::new();
        let mut msgs = BTreeSet::new();
        let mut keys = BTreeSet::new();
        for action in BASE_ACTIONS {
            assert!(
                action.id.contains('.'),
                "action id must be namespaced: {}",
                action.id
            );
            assert!(ids.insert(action.id), "duplicate action id: {}", action.id);
            assert!(
                msgs.insert(action.script_message),
                "duplicate script_message: {}",
                action.script_message
            );
            assert!(
                keys.insert(action.label_key),
                "duplicate label_key: {}",
                action.label_key
            );
            assert!(!action.default_label.trim().is_empty());
            extract_placeholders(action.default_label).unwrap();
        }
        assert_eq!(
            find_action_by_id("subtitles.mode_cycle").map(|a| a.script_message),
            Some("neon-sub-mode-cycle")
        );
        assert_eq!(
            find_action_by_message("neon-hud-toggle").map(|a| a.id),
            Some("ui.hud_toggle")
        );
    }

    #[test]
    fn preset_shortcut_help_matches_the_generated_fullscreen_binding() {
        use crate::config::InputPreset;
        for (preset, expected) in [
            (InputPreset::Default, "MBTN_LEFT_DBL"),
            (InputPreset::Potplayer, "MBTN_RIGHT_DBL"),
        ] {
            let actions = actions_for_preset(preset);
            assert_eq!(actions.len(), BASE_ACTIONS.len());
            assert_eq!(
                actions
                    .iter()
                    .find(|action| action.id == "ui.primary_double")
                    .unwrap()
                    .default_binding,
                Some(expected)
            );
        }
        assert_eq!(
            find_action_by_id("ui.primary_double")
                .unwrap()
                .default_binding,
            Some("MBTN_LEFT_DBL")
        );
    }

    #[test]
    fn translation_placeholder_lint_catches_drift_and_malformed_braces() {
        assert!(
            validate_translation_placeholders(
                "Skipped {label} ({seconds}s)",
                "Sauté {label} ({seconds}s)"
            )
            .is_ok()
        );
        assert!(
            validate_translation_placeholders("Skipped {label} ({seconds}s)", "Skipped {label}")
                .is_err()
        );
        assert!(extract_placeholders("Bad {Name}").is_err());
        assert!(extract_placeholders("Unclosed {label").is_err());
        assert!(extract_placeholders("Escaped {{ok}} {label}").is_ok());
    }
}
