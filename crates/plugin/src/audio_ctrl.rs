use std::time::{Duration, Instant};

use neon_core::{acoustics, config::AcousticsMode};
use serde_json::Value;

use crate::mpv_abi::MpvHandle;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AudioPath {
    Waiting,
    Pcm,
    Passthrough,
    PassthroughRequested,
}

impl AudioPath {
    pub(crate) fn detect(mpv: &MpvHandle) -> Self {
        let input = mpv.get_property_string("audio-params/format");
        let output = mpv.get_property_string("audio-out-params/format");
        if [&input, &output].into_iter().any(|format| {
            format
                .as_deref()
                .is_some_and(|value| value.to_ascii_lowercase().starts_with("spdif"))
        }) {
            return Self::Passthrough;
        }
        let requested = mpv
            .get_property_string("options/audio-spdif")
            .unwrap_or_default();
        let codec = mpv.get_property_string("current-tracks/audio/codec");
        if requested.split(',').any(|entry| {
            let entry = entry.trim().to_ascii_lowercase();
            !entry.is_empty()
                && codec.as_deref().map_or_else(
                    || {
                        mpv.get_property_flag("idle-active") != Some(false)
                            || mpv.get_property_string("aid").as_deref() != Some("no")
                    },
                    |codec| {
                        let codec = codec.to_ascii_lowercase();
                        entry == codec || (entry == "dts-hd" && codec == "dts")
                    },
                )
        }) {
            return Self::PassthroughRequested;
        }
        if input.is_some_and(|value| !value.is_empty())
            && output.is_some_and(|value| !value.is_empty())
        {
            Self::Pcm
        } else {
            Self::Waiting
        }
    }

    pub(crate) fn blocked(self) -> bool {
        matches!(self, Self::Passthrough | Self::PassthroughRequested)
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Pcm => "pcm",
            Self::Passthrough => "passthrough",
            Self::PassthroughRequested => "passthrough_requested",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Filter {
    Absent,
    Known(AcousticsMode),
    Foreign,
    Unavailable,
}

fn filter(mpv: &MpvHandle) -> Filter {
    let Some(filters) = mpv.get_property_json("af") else {
        return Filter::Unavailable;
    };
    let Some(filters) = filters.as_array() else {
        return Filter::Unavailable;
    };
    let mut neon = filters
        .iter()
        .filter(|f| f.get("label").and_then(Value::as_str) == Some("neon"));
    let Some(f) = neon.next() else {
        return Filter::Absent;
    };
    if neon.next().is_some()
        || f.get("enabled").and_then(Value::as_bool) != Some(true)
        || f.get("name").and_then(Value::as_str) != Some("lavfi")
    {
        return Filter::Foreign;
    }
    let graph = f
        .get("params")
        .and_then(|p| p.get("graph"))
        .and_then(Value::as_str);
    [AcousticsMode::Night, AcousticsMode::Headphones]
        .into_iter()
        .find(|mode| {
            acoustics::lavfi_filter(*mode)
                .and_then(|s| s.strip_prefix("lavfi=["))
                .and_then(|s| s.strip_suffix(']'))
                == graph
        })
        .map_or(Filter::Foreign, Filter::Known)
}

fn initialized(mpv: &MpvHandle, path: AudioPath) -> bool {
    path == AudioPath::Pcm
        && mpv
            .get_property_json("af-metadata/neon")
            .is_some_and(|value| value.is_object())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failure {
    Apply,
    Unconfirmed,
    Remove,
}

impl Failure {
    fn notice(self) -> &'static str {
        match self {
            Self::Apply => "Audio profile unavailable",
            Self::Unconfirmed => "Audio filter initialization not confirmed",
            Self::Remove => "Audio profile removal incomplete",
        }
    }
}

pub(crate) struct Acoustics {
    pub(crate) requested: AcousticsMode,
    owned: Option<AcousticsMode>,
    user_override: bool,
    failure: Option<Failure>,
    pending_since: Option<Instant>,
    path: AudioPath,
    aid: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Evidence {
    pub(crate) configured: Option<AcousticsMode>,
    pub(crate) applied: Option<AcousticsMode>,
    pub(crate) status: &'static str,
    pub(crate) path: AudioPath,
}

impl Acoustics {
    pub(crate) fn new(mpv: &MpvHandle, requested: AcousticsMode) -> Self {
        let user_override = !mpv.automatic_allowed("af")
            || mpv
                .get_property_json("af")
                .and_then(|v| v.as_array().map(|entries| !entries.is_empty()))
                .unwrap_or(false);
        Self {
            requested,
            owned: None,
            user_override,
            failure: None,
            pending_since: None,
            path: AudioPath::detect(mpv),
            aid: mpv.get_property_i64("aid"),
        }
    }

    pub(crate) fn error(&self) -> Option<&'static str> {
        self.failure.map(Failure::notice)
    }

    fn observe_ownership(&mut self, observed: Filter) {
        if let Some(mode) = self.owned
            && observed != Filter::Known(mode)
            && observed != Filter::Unavailable
        {
            self.owned = None;
            self.pending_since = None;
            self.user_override = true;
        }
    }

    fn remove_owned(&mut self, mpv: &MpvHandle) -> bool {
        let observed = filter(mpv);
        self.observe_ownership(observed);
        let Some(mode) = self.owned else {
            return true;
        };
        if observed != Filter::Known(mode) {
            self.failure = Some(Failure::Remove);
            return false;
        }
        let _ = mpv.command(&["af", "remove", "@neon"]);
        if filter(mpv) == Filter::Absent {
            self.owned = None;
            self.pending_since = None;
            return true;
        }
        self.failure = Some(Failure::Remove);
        false
    }

    pub(crate) fn end_file(&mut self, mpv: &MpvHandle) {
        self.failure = None;
        self.remove_owned(mpv);
        self.pending_since = None;
        self.aid = None;
    }

    pub(crate) fn request(
        &mut self,
        mpv: &MpvHandle,
        mode: AcousticsMode,
        path: AudioPath,
        now: Instant,
    ) {
        self.requested = mode;
        self.failure = None;
        let observed = filter(mpv);
        self.observe_ownership(observed);
        if observed != Filter::Unavailable {
            self.user_override = !(observed == Filter::Absent || self.owned.is_some());
        }
        self.reconcile(mpv, path, now);
    }

    pub(crate) fn reconcile(&mut self, mpv: &MpvHandle, path: AudioPath, now: Instant) {
        if self.path.blocked() != path.blocked() {
            self.failure = None;
        }
        if let Some(aid) = mpv.get_property_i64("aid")
            && self.aid != Some(aid)
        {
            self.aid = Some(aid);
            self.failure = None;
        }
        self.path = path;
        let observed = filter(mpv);
        self.observe_ownership(observed);
        if self.owned.is_none() && matches!(observed, Filter::Foreign | Filter::Known(_)) {
            self.user_override = true;
        }
        if path.blocked() || self.requested == AcousticsMode::Reference {
            if self.failure != Some(Failure::Remove) {
                self.remove_owned(mpv);
            }
            return;
        }
        if self.user_override
            || self.failure.is_some()
            || observed == Filter::Unavailable
            || (self.owned.is_none() && observed != Filter::Absent)
        {
            return;
        }
        if self.owned == Some(self.requested) {
            if initialized(mpv, path) {
                self.pending_since = None;
            } else {
                let pending = *self.pending_since.get_or_insert(now);
                if path == AudioPath::Waiting
                    && mpv.get_property_flag("idle-active") == Some(false)
                    && mpv.get_property_i64("aid").is_some()
                    && now.duration_since(pending) >= Duration::from_secs(2)
                    && self.remove_owned(mpv)
                {
                    self.failure = Some(Failure::Unconfirmed);
                }
            }
            return;
        }
        if path != AudioPath::Pcm {
            return;
        }
        let Some(graph) = acoustics::lavfi_filter(self.requested) else {
            return;
        };
        if mpv.command(&["af", "add", &format!("@neon:{graph}")]) < 0 {
            self.failure = Some(Failure::Apply);
            return;
        }
        let actual = filter(mpv);
        if actual == Filter::Known(self.requested) || actual == Filter::Unavailable {
            self.owned = Some(self.requested);
            self.pending_since = Some(now);
        } else {
            self.observe_ownership(actual);
            self.failure = Some(Failure::Unconfirmed);
        }
    }

    pub(crate) fn evidence(&self, mpv: &MpvHandle) -> Evidence {
        let observed = filter(mpv);
        let path = AudioPath::detect(mpv);
        let configured = match observed {
            Filter::Absent => Some(AcousticsMode::Reference),
            Filter::Known(mode) => Some(mode),
            _ => None,
        };
        let applied = if observed == Filter::Absent {
            Some(AcousticsMode::Reference)
        } else {
            self.owned
                .filter(|&mode| observed == Filter::Known(mode) && initialized(mpv, path))
        };
        let status = if self.failure == Some(Failure::Remove) {
            "restore_incomplete"
        } else if self.user_override
            || observed == Filter::Foreign
            || (matches!(observed, Filter::Known(_)) && self.owned.is_none())
        {
            "custom"
        } else if self.requested != AcousticsMode::Reference && path.blocked() {
            "suspended"
        } else if self.failure.is_some() {
            "failed"
        } else if self.requested == AcousticsMode::Reference && observed == Filter::Absent {
            "reference"
        } else if applied == Some(self.requested) {
            "initialized"
        } else if self.owned == Some(self.requested) && observed == Filter::Known(self.requested) {
            "configured"
        } else if observed == Filter::Unavailable {
            "unavailable"
        } else {
            "waiting"
        };
        Evidence {
            configured,
            applied,
            status,
            path,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mpv_abi::test_support::MockMpv;

    #[test]
    fn initialized_instance_is_distinct_from_configured_filter_and_preserves_user_chain() {
        let mut mock = MockMpv::new(&[
            (
                "af",
                r#"[{"label":"user","name":"lavfi","enabled":true,"params":{"graph":"volume=0.9"}}]"#,
            ),
            ("idle-active", "yes"),
        ]);
        let start = Instant::now();
        let mut controller = Acoustics::new(mock.handle(), AcousticsMode::Night);
        controller.request(
            mock.handle(),
            AcousticsMode::Night,
            AudioPath::Waiting,
            start,
        );
        assert_eq!(controller.evidence(mock.handle()).status, "waiting");
        assert_eq!(filter(mock.handle()), Filter::Absent);
        mock.set_prop("idle-active", "no");
        mock.set_prop("aid", "1");
        mock.set_prop("audio-params/format", "floatp");
        mock.set_prop("audio-out-params/format", "floatp");
        mock.set_prop("current-tracks/audio/codec", "aac");
        controller.reconcile(mock.handle(), AudioPath::detect(mock.handle()), start);
        let evidence = controller.evidence(mock.handle());
        assert_eq!(evidence.configured, Some(AcousticsMode::Night));
        assert_eq!(evidence.applied, None);
        assert_eq!(evidence.status, "configured");
        mock.set_prop("af-metadata/neon", "{}");
        assert_eq!(controller.evidence(mock.handle()).status, "initialized");
        assert_eq!(
            controller.evidence(mock.handle()).applied,
            Some(AcousticsMode::Night)
        );
        mock.set_prop("options/audio-spdif", "ac3");
        mock.set_prop("current-tracks/audio/codec", "ac3");
        assert_eq!(
            AudioPath::detect(mock.handle()),
            AudioPath::PassthroughRequested
        );
        controller.reconcile(mock.handle(), AudioPath::detect(mock.handle()), start);
        assert_eq!(filter(mock.handle()), Filter::Absent);
        assert_eq!(controller.evidence(mock.handle()).status, "suspended");
        assert!(mock.prop("af").unwrap().contains("volume=0.9"));
        mock.set_prop("current-tracks/audio/codec", "aac");
        controller.reconcile(mock.handle(), AudioPath::detect(mock.handle()), start);
        assert_eq!(filter(mock.handle()), Filter::Known(AcousticsMode::Night));
        assert_eq!(controller.evidence(mock.handle()).applied, None);
        mock.set_prop("af-metadata/neon", "{}");
        mock.fail_property("af", -1);
        controller.request(
            mock.handle(),
            AcousticsMode::Headphones,
            AudioPath::Pcm,
            start,
        );
        assert_eq!(controller.evidence(mock.handle()).status, "failed");
        assert_eq!(
            controller.evidence(mock.handle()).applied,
            Some(AcousticsMode::Night)
        );
        assert!(mock.prop("af").unwrap().contains("volume=0.9"));
    }

    #[test]
    fn foreign_label_and_unconfirmed_initialization_fail_closed() {
        let mut mock = MockMpv::new(&[
            (
                "af",
                r#"[{"label":"neon","name":"lavfi","enabled":true,"params":{"graph":"nonexistent_filter_xyz=1"}}]"#,
            ),
            ("idle-active", "no"),
            ("audio-params/format", "floatp"),
            ("audio-out-params/format", "floatp"),
            ("aid", "1"),
        ]);
        let now = Instant::now();
        let mut controller = Acoustics::new(mock.handle(), AcousticsMode::Night);
        let before = mock.prop("af");
        controller.request(mock.handle(), AcousticsMode::Reference, AudioPath::Pcm, now);
        assert_eq!(mock.prop("af"), before);
        assert_eq!(controller.evidence(mock.handle()).status, "custom");
        assert_eq!(controller.evidence(mock.handle()).applied, None);
        mock.set_prop("af", "[]");
        controller.request(mock.handle(), AcousticsMode::Night, AudioPath::Pcm, now);
        assert_eq!(controller.evidence(mock.handle()).status, "configured");
        mock.set_prop("audio-out-params/format", "");
        controller.reconcile(
            mock.handle(),
            AudioPath::Waiting,
            now + Duration::from_secs(3),
        );
        assert_eq!(controller.evidence(mock.handle()).status, "failed");
        assert_eq!(filter(mock.handle()), Filter::Absent);
    }
}
