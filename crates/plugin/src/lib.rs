mod anilist;
mod audio_ctrl;
mod buffer;
mod cache_ctrl;
mod connectivity;
mod continuity;
mod discovery;
mod history;
mod http_retry;
mod http_tls;
mod http_transport;
mod moments;
mod mpv_abi;
mod option_ownership;
mod picture_compare;
mod power;
#[path = "../../power_source.rs"]
mod power_source;
mod prefs;
mod quality_ctrl;
mod search_state;
mod shader_assets;
mod skip_state;
mod state;
mod state_io;
mod subs_ctrl;
#[cfg(windows)]
#[path = "../../windows_directory.rs"]
mod windows_directory;
#[cfg(windows)]
#[path = "../../windows_session.rs"]
mod windows_session;
mod worker;

#[cfg(target_os = "windows")]
pub use crate::mpv_abi::win_symbols::*;

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use neon_core::acoustics;
use neon_core::cache::CacheDecision;
use neon_core::config::{AcousticsMode, NeonConfig, ShaderMode, SubtitleMode, TierSetting};
use neon_core::governor::{Governor, GovernorAction};
use neon_core::quality::{ContentKind, QualityPlan};
use neon_core::skip::parse_anime_episode;
use neon_core::subs::scorer::{SessionSubLearner, classify_audio};
use neon_core::subs::search::search_cues;
use neon_core::title::clean_local_basename;

use crate::audio_ctrl::{Acoustics, AudioPath};
use crate::continuity::{
    AudioCandidate, Continuity, LiveMediaIdentity, Resolution as TrackResolution, SUB_SLOTS,
    Scope as TrackScope, Status as TrackStatus, audio_candidates, explicit_option, observed_slot,
};
use crate::history::{HistoryState, ResumeRequest, TrackedMedia};
use crate::mpv_abi::{
    MPV_FORMAT_DOUBLE, MPV_FORMAT_FLAG, MPV_FORMAT_INT64, MpvHandle, OwnedMpvEvent,
    client_api_supported, client_api_version_parts,
};
use crate::prefs::PrefsStore;
use crate::search_state::SubSearchState;
use crate::skip_state::{SegmentSource, SkipState};
use crate::state::{
    CapabilityFlags, Epochs, FilterEvidence, LiveTelemetry, PictureProtocolState,
    STATE_SCHEMA_VERSION, SearchTelemetry, SkipTelemetry, StatePublisher, SubtitleProtocolState,
    WorkloadEvidence, power_label, publish, resolution_label, shader_names,
};
use crate::worker::{BackgroundWorker, WorkerResult, WorkerTask};

#[derive(Clone, Copy, PartialEq, Eq)]
enum SkipProvider {
    AniSkip,
    SkipDb,
}

struct SkipRequest {
    id: u64,
    provider: SkipProvider,
    duration: f64,
    started: Instant,
}

struct PluginRuntime {
    pending_ac: Option<neon_core::config::HardwareTier>,
    observed_power: neon_core::governor::PowerSource,
    battery_workload: Option<neon_core::workload::Workload>,
    workload: Option<neon_core::workload::Workload>,
    workload_evidence: Option<WorkloadEvidence>,
    calibration_device: Option<neon_core::workload::CalibrationDevice>,
    config_dir: Option<PathBuf>,
    settings_child: Option<std::process::Child>,
    volume_initialized: bool,
    history: HistoryState,
    pending_history_resume: Option<ResumeRequest>,
    moments: moments::Moments,
    history_error: Option<&'static str>,
    cfg: NeonConfig,
    governor: Governor,
    prefs: PrefsStore,
    sub_learner: SessionSubLearner,
    worker: BackgroundWorker,
    started_at: Instant,
    pressure: quality_ctrl::PlaybackPressure,
    pressure_label: &'static str,
    last_gov_sample: Instant,
    last_power_poll: Instant,
    file_loaded_at: Option<Instant>,
    live_media: Option<LiveMediaIdentity>,
    pending_resize_at: Option<Instant>,
    last_quality_inputs: Option<quality_ctrl::QualityInputs>,
    peak_fps: f64,
    rebuffer: cache_ctrl::Rebuffer,
    cache_readjust: cache_ctrl::CacheController,
    finder: discovery::Finder,
    gen_id: u64,
    skip_request: Option<SkipRequest>,
    allow_online_segments: bool,
    aniskip_status: Option<&'static str>,
    anilist: anilist::Session,
    skipdb_status: Option<&'static str>,
    clip_export: Option<(u64, Instant)>,
    epochs: Epochs,
    state_publisher: RefCell<StatePublisher>,
    last_action_id: Option<String>,
    sub_write: Option<subs_ctrl::SubtitleWrite>,
    sub_observed: [Option<Option<i64>>; 2],
    sub_audio: Option<i64>,
    sub_inventory: Vec<neon_core::subs::scorer::SubTrack>,
    search: SubSearchState,
    played: Option<[search_state::PlayedLines; 2]>,

    shader_mode: ShaderMode,
    acoustics: Acoustics,
    smooth_pans: bool,
    smooth_audio_blocked: bool,
    smooth_pans_error: Option<&'static str>,
    sub_mode: SubtitleMode,
    sub_pins: [bool; 2],
    retry_selection: Option<subs_ctrl::RetrySelection>,
    external_timing: subs_ctrl::ExternalTimingSnapshot,
    verified_sub_timing: [Option<i64>; 2],
    continuity: Continuity,
    audio_inventory: Option<Vec<AudioCandidate>>,
    audio_observed: Option<Option<i64>>,
    audio_reset_on_load: bool,
    explicit_audio: Option<String>,
    commandline_audio: Option<String>,
    commandline_subtitles: [Option<String>; 2],
    explicit_subtitles: [Option<String>; 2],
    dual_available: bool,
    subs_ready_for_file: bool,
    manual_deband: Option<bool>,
    hud_visible: bool,
    comparison: Option<picture_compare::Comparison>,
    plan_since: Instant,

    active_plan: Option<QualityPlan>,
    shader_inventory: shader_assets::ShaderInventory,
    shader_issues: Vec<state::ShaderIssue>,
    active_cache: CacheDecision,
    skip: SkipState,
    system_ram_mib: u64,
}

impl PluginRuntime {
    #[cfg(test)]
    fn new(mpv: &MpvHandle) -> Self {
        Self::with_config(mpv, None, NeonConfig::default(), Default::default())
    }

    fn with_config(
        mpv: &MpvHandle,
        config_dir: Option<PathBuf>,
        mut cfg: NeonConfig,
        measurements: neon_core::workload::PowerCalibration,
    ) -> Self {
        if let Some(dir) = config_dir.as_deref()
            && mpv.get_property_flag("options/config") != Some(false)
        {
            mpv.load_user_options(dir);
        }
        let private = std::env::var("NEON_PRIVATE").as_deref() == Ok("1");
        let allow_online_segments = !private && std::env::var("NEON_OFFLINE").as_deref() != Ok("1");
        if !allow_online_segments {
            cfg.skip.aniskip = false;
        }
        if private {
            cfg.ui.hub_history = false;
        }
        let prefs = config_dir
            .as_deref()
            .filter(|_| !private)
            .map_or_else(PrefsStore::in_memory, PrefsStore::load);
        if let Some(error) = prefs.error() {
            mpv.show_text(error, 2500);
        }
        if let Some(vol) = prefs.volume()
            && mpv.get_property_flag("option-info/volume/set-from-commandline") != Some(true)
            && mpv
                .get_property_f64("volume")
                .is_some_and(|cur| (cur - f64::from(cfg.audio.default_volume)).abs() < 1e-6)
            && let Some(max) = mpv
                .get_property_f64("volume-max")
                .filter(|v| v.is_finite() && *v >= 0.)
        {
            let _ = mpv.set_property_string("volume", &vol.min(max).to_string());
        }

        let base_tier = cfg.effective_tier();
        let mut governor = Governor::new(
            base_tier,
            cfg.hardware.drop_governor,
            cfg.hardware.battery_guard,
        );
        let initial_power = power::probe_power_source();
        let _ = governor.on_power_update(initial_power, cfg.video.smooth_pans);
        let smooth_audio_blocked = AudioPath::detect(mpv).blocked();
        let smooth_pans_error = if cfg.video.smooth_pans {
            let enabled = !(smooth_audio_blocked
                || cfg.hardware.battery_guard
                    && initial_power == neon_core::governor::PowerSource::Battery);
            quality_ctrl::configure_smooth_pans(mpv, enabled).err()
        } else {
            None
        };
        if let Some(error) = smooth_pans_error {
            mpv.show_text(error, 1800);
        }
        let system_ram_mib = power::probe_total_ram_mib();
        let constrained = (1..=8192).contains(&system_ram_mib)
            && std::thread::available_parallelism().is_ok_and(|n| n.get() >= 6);
        let _ = mpv.set_property_string(
            "user-data/neon/low-memory-decode",
            if constrained { "yes" } else { "no" },
        );
        let opted_out = config_dir.as_ref().is_some_and(|dir| {
            match state_io::read_text(&dir.join("user.conf"), 1024 * 1024) {
                Ok(s) => s.lines().any(|line| {
                    let key = line.split('#').next().unwrap_or("").trim();
                    key == "no-save-watch-history"
                        || key.split_once('=').is_some_and(|(k, v)| {
                            k.trim() == "save-watch-history"
                                && matches!(
                                    v.trim().trim_matches(['"', '\'']),
                                    "no" | "false" | "0"
                                )
                        })
                }),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                Err(_) => true,
            }
        });
        let commandline_opt_out =
            ["save-watch-history", "save-position-on-quit"]
                .iter()
                .any(|key| {
                    mpv.get_property_flag(&format!("option-info/{key}/set-from-commandline"))
                        == Some(true)
                        && mpv.get_property_flag(&format!("options/{key}")) == Some(false)
                });
        let save_watch_history =
            !private && cfg.ui.hub_history && !opted_out && !commandline_opt_out;
        let worker = BackgroundWorker::spawn(mpv.waker());
        let now = Instant::now();

        let workload = measurements.ac.workload.filter(|w| {
            cfg.hardware.tier == neon_core::config::TierSetting::Auto
                && w.maximum_tier() == base_tier
        });
        let mut rt = Self {
            workload,
            workload_evidence: None,
            pending_ac: None,
            observed_power: initial_power,
            battery_workload: measurements.battery,
            calibration_device: std::env::var("NEON_CALIBRATION_DEVICE")
                .ok()
                .filter(|s| s.len() <= 1024)
                .and_then(|s| serde_json::from_str(&s).ok()),
            config_dir,
            settings_child: None,
            volume_initialized: false,
            history: HistoryState::new(save_watch_history),
            pending_history_resume: save_watch_history
                .then(ResumeRequest::from_launch)
                .flatten(),
            moments: moments::Moments::new(private),
            history_error: None,
            shader_mode: cfg.video.shader_mode,
            acoustics: Acoustics::new(mpv, cfg.audio.acoustics),
            smooth_pans: cfg.video.smooth_pans,
            smooth_audio_blocked,
            smooth_pans_error,
            sub_mode: cfg.subtitles.default_mode,
            sub_pins: [false; 2],
            retry_selection: None,
            external_timing: Default::default(),
            verified_sub_timing: [None; 2],
            continuity: Continuity::default(),
            audio_inventory: None,
            audio_observed: None,
            audio_reset_on_load: false,
            explicit_audio: None,
            commandline_audio: Self::commandline_track_option(mpv, "aid"),
            commandline_subtitles: SUB_SLOTS.map(|slot| Self::commandline_track_option(mpv, slot)),
            explicit_subtitles: [None, None],
            dual_available: false,
            subs_ready_for_file: false,
            hud_visible: cfg.ui.render_hud,
            finder: discovery::Finder::new(private, &cfg.subtitles.slang),
            cfg,
            governor,
            prefs,
            sub_learner: SessionSubLearner::default(),
            worker,
            started_at: now,
            pressure: quality_ctrl::PlaybackPressure::default(),
            pressure_label: "",
            last_gov_sample: now,
            last_power_poll: now,
            file_loaded_at: None,
            live_media: None,
            pending_resize_at: None,
            last_quality_inputs: None,
            peak_fps: 0.,
            rebuffer: cache_ctrl::Rebuffer::default(),
            cache_readjust: cache_ctrl::CacheController::default(),
            gen_id: 0,
            skip_request: None,
            allow_online_segments,
            aniskip_status: None,
            anilist: anilist::Session::default(),
            skipdb_status: None,
            clip_export: None,
            epochs: Epochs::default(),
            state_publisher: RefCell::new(StatePublisher::default()),
            last_action_id: None,
            sub_write: None,
            sub_observed: [None; 2],
            sub_audio: None,
            sub_inventory: Vec::new(),
            search: SubSearchState::default(),
            played: None,
            manual_deband: None,
            comparison: None,
            plan_since: now,
            active_plan: None,
            shader_inventory: shader_assets::ShaderInventory::default(),
            shader_issues: Vec::new(),
            active_cache: CacheDecision::inactive(),
            skip: SkipState::default(),
            system_ram_mib,
        };

        publish(
            mpv,
            "user-data/neon/actions",
            &neon_core::actions::actions_for_preset(rt.cfg.input.preset),
        );
        rt.refresh_history(mpv);
        rt.moments.clear(mpv, rt.gen_id);
        rt.publish_telemetry(mpv);
        rt
    }

    fn elapsed_secs(&self) -> f64 {
        self.started_at.elapsed().as_secs_f64()
    }

    fn media_current(&self, mpv: &MpvHandle) -> bool {
        self.file_loaded_at.is_some()
            && self
                .live_media
                .as_ref()
                .is_some_and(|media| media.matches(mpv))
    }

    fn media_transitioning(&self, mpv: &MpvHandle) -> bool {
        self.file_loaded_at.is_some() && !self.media_current(mpv)
    }

    fn on_file_loaded(&mut self, mpv: &MpvHandle, expected_entry: Option<i64>) {
        let identity = LiveMediaIdentity::capture(mpv);
        if identity
            .as_ref()
            .and_then(LiveMediaIdentity::entry)
            .zip(expected_entry)
            .is_some_and(|(live, expected)| live != expected)
        {
            return;
        }
        self.live_media = identity.map(|identity| identity.with_expected_entry(expected_entry));
        self.subs_ready_for_file = false;
        let transition = self.continuity.begin(mpv);
        let previous_external = std::mem::take(&mut self.external_timing);
        self.verified_sub_timing = [None; 2];
        if !transition.reload {
            if self.epochs.load == 0 && self.commandline_audio.is_none() {
                self.commandline_audio = Self::commandline_track_option(mpv, "aid");
            }
            self.explicit_audio =
                if mpv.get_property_flag("option-info/aid/set-locally") == Some(true) {
                    Self::explicit_track_option(mpv, "aid")
                } else {
                    self.commandline_audio.clone()
                };
            if self.epochs.load == 0 {
                for (i, slot) in SUB_SLOTS.into_iter().enumerate() {
                    if self.commandline_subtitles[i].is_none() {
                        self.commandline_subtitles[i] = Self::commandline_track_option(mpv, slot);
                    }
                }
            }
            self.explicit_subtitles = std::array::from_fn(|i| {
                let slot = SUB_SLOTS[i];
                if mpv.get_property_flag(&format!("option-info/{slot}/set-locally")) == Some(true) {
                    Self::explicit_track_option(mpv, slot)
                } else {
                    self.commandline_subtitles[i].clone()
                }
            });
        }
        self.gen_id = self.epochs.next_load();
        self.worker.advance_load(self.gen_id);
        self.skip_request = None;
        self.aniskip_status = None;
        self.anilist.clear(mpv);
        self.skipdb_status = None;
        let _ = mpv.set_property_string("user-data/neon/lookup", "");
        let _ = mpv.set_property_string("user-data/neon/aniskip-episode-hint", "");
        let _ = mpv.set_property_string("user-data/neon/anilist-title-hint", "");
        let _ = mpv.set_property_string("user-data/neon/skipdb-lookup", "");
        self.sub_write = None;
        self.sub_observed = [None; 2];
        self.sub_audio = None;
        self.sub_inventory.clear();
        self.sub_learner = SessionSubLearner::default();
        self.sub_pins = [false; 2];
        self.last_action_id = None;
        self.search.invalidate();
        self.worker.cancel_subtitle_search();
        self.pressure = quality_ctrl::PlaybackPressure::default();
        self.pressure_label = if quality_ctrl::picture_media(mpv) == state::PictureMedia::Moving {
            "Settling"
        } else {
            ""
        };
        let _ = mpv.set_property_string("user-data/neon/pressure", self.pressure_label);
        if !transition.reload {
            self.manual_deband = None;
            self.peak_fps = 0.;
        }
        self.comparison = None;

        self.file_loaded_at = Some(Instant::now());
        self.shader_inventory.clear();
        self.shader_issues.clear();
        self.moments
            .loaded(mpv, self.config_dir.as_deref(), self.gen_id);
        self.pending_resize_at = None;
        self.last_quality_inputs = None;
        let reload_entry = mpv
            .get_property_json("user-data/neon/reload-entry")
            .as_ref()
            .and_then(serde_json::Value::as_str)
            .and_then(|id| id.parse::<i64>().ok());
        let resume_target = if reload_entry.is_some()
            && self.live_media.as_ref().and_then(LiveMediaIdentity::entry) == reload_entry
        {
            mpv.get_property_f64("user-data/neon/reload-position")
        } else if transition.reload
            && mpv.get_property_flag("user-data/neon/retrying") == Some(true)
        {
            mpv.get_property_f64("user-data/neon/retry-position")
        } else {
            None
        }
        .filter(|pos| {
            pos.is_finite()
                && *pos >= 0.
                && mpv
                    .get_property_f64("duration")
                    .is_some_and(|duration| *pos < duration)
        });
        self.skip
            .reset_for_file(transition.reload, self.gen_id, resume_target);

        let drops = mpv.frame_drops();
        self.governor.on_file_loaded(self.elapsed_secs(), drops);
        self.resume_ac(mpv);

        let path = mpv.get_property_string("path").unwrap_or_default();
        let single_edition = mpv
            .get_property_json("edition-list")
            .is_some_and(|list| list.as_array().is_some_and(|editions| editions.len() <= 1));
        if self.history.save
            && let Some(local) = history::local_path(&path)
        {
            self.history
                .begin(self.config_dir.as_deref(), &local, false);
        }
        let resume = match (
            self.config_dir
                .as_deref()
                .filter(|_| self.history.save && single_edition),
            history::local_path(&path),
            mpv.get_property_f64("duration"),
        ) {
            (Some(dir), Some(local), Some(duration)) => {
                match HistoryState::resume_entry(dir, &local, duration) {
                    Ok(position) => {
                        self.observe_history_read(mpv, None);
                        position
                    }
                    Err(error) => {
                        self.observe_history_read(mpv, Some(error));
                        None
                    }
                }
            }
            _ => None,
        };
        let _ = mpv.set_property_string(
            "user-data/neon/resume",
            &resume
                .as_ref()
                .map_or(0., |entry| entry.time_pos)
                .to_string(),
        );
        let _ = mpv.set_property_string(
            "user-data/neon/resume-id",
            resume
                .as_ref()
                .and_then(|entry| entry.record_id.as_deref())
                .unwrap_or(""),
        );

        if let Some(request) = self.pending_history_resume.take() {
            let result = match (
                self.config_dir.as_deref(),
                history::local_path(&path),
                mpv.get_property_f64("duration"),
            ) {
                (Some(dir), Some(local), Some(duration))
                    if local == request.path
                        && self.history.save
                        && single_edition
                        && mpv.get_property_flag("seekable") == Some(true) =>
                {
                    HistoryState::resume_requested(dir, &request, duration)
                }
                _ => Ok(None),
            };
            match result {
                Ok(Some(_)) if request.restart => self.history.request_restart(),
                Ok(Some(position)) => {
                    if mpv.command(&["seek", &position.to_string(), "absolute+exact"]) < 0 {
                        mpv.show_text("Could not resume saved position", 1800);
                    } else {
                        self.skip.on_seek();
                    }
                }
                Ok(None) => mpv.show_text(
                    "Saved position no longer matches · Playing from beginning",
                    2400,
                ),
                Err(error) => {
                    self.observe_history_read(mpv, Some(error));
                    mpv.show_text(error, 1800);
                }
            }
        }
        let is_net = cache_ctrl::is_network_path(&path);
        self.played = is_net.then(Default::default);
        if is_net {
            let _ = mpv.set_property_string("user-data/neon/link", connectivity::hint());
        }
        let has_forced_title = mpv
            .get_property_string("force-media-title")
            .is_some_and(|s| !s.trim().is_empty());
        if !has_forced_title && std::env::var("NEON_PRIVATE").as_deref() != Ok("1") {
            if is_net {
                self.epochs.next_request();
                self.worker.send(WorkerTask::ResolveHttpTitle {
                    gen_id: self.gen_id,
                    url: path,
                });
            } else if let Some(base) = clean_local_basename(&path) {
                let _ = mpv.set_property_string("force-media-title", &base);
            }
        }

        self.apply_quality_plan(mpv);
        self.apply_smart_cache(mpv, is_net);
        let reset_audio = transition.reset_audio || std::mem::take(&mut self.audio_reset_on_load);
        self.reconcile_audio(mpv, reset_audio);
        if !self.cfg.subtitles.smart_subs || self.cfg.subtitles.slang.is_empty() {
            for (i, slot) in SUB_SLOTS.into_iter().enumerate() {
                if transition.reset_subs[i] && self.explicit_subtitles[i].is_none() {
                    let _ = mpv.set_property_string(slot, if i == 0 { "auto" } else { "no" });
                    let visibility = ["sub-visibility", "secondary-sub-visibility"][i];
                    if !explicit_option(mpv, visibility) {
                        let _ =
                            mpv.set_property_string(visibility, if i == 0 { "yes" } else { "no" });
                    }
                }
            }
        }
        if !transition.reload {
            self.reconcile_explicit_subtitles(mpv);
        }
        if let Some(saved) = self.retry_selection.take()
            && let Some(restored) = saved.restore(mpv, &mut self.sub_pins)
        {
            let tracks = subs_ctrl::parse_track_list(mpv).2;
            for (slot, restored) in restored.into_iter().enumerate() {
                if restored {
                    self.continuity.record_sub(
                        slot,
                        mpv.get_property_i64(SUB_SLOTS[slot]),
                        &tracks,
                    );
                }
            }
            self.retry_selection = Some(saved);
        }
        if transition.reload {
            self.reconcile_explicit_subtitles(mpv);
        }
        if mpv.get_property_flag("user-data/neon/retrying") == Some(true) {
            let _ = mpv.set_property_string("user-data/neon/retrying", "no");
        }
        let _ = mpv.set_property_string("user-data/neon/reload-entry", "");
        let _ = mpv.set_property_string("user-data/neon/reload-position", "");
        let _ = mpv.set_property_string("user-data/neon/retry-position", "");
        self.reconcile_subtitle_choices(mpv);
        self.apply_smart_subtitles(mpv);
        self.external_timing.observe(mpv, [false; 2]);
        if transition.reload {
            self.verified_sub_timing = previous_external.verified(&self.external_timing);
        }
        self.subs_ready_for_file = true;
        self.finder.catalog(mpv, self.gen_id);
        self.refresh_skip_intervals(mpv);
        if self.cfg.skip.enabled {
            self.skip.publish_catalog(mpv, self.gen_id);
        }
        self.update_tracked_media(mpv);
        self.reconcile_audio_controls(mpv);
        self.publish_telemetry(mpv);
    }

    fn subtitle_snapshot(mpv: &MpvHandle) -> (Option<i64>, Vec<neon_core::subs::scorer::SubTrack>) {
        let (audio, _, mut tracks) = subs_ctrl::parse_track_list(mpv);
        for track in &mut tracks {
            track.selected = false;
        }
        tracks.sort_by_key(|track| track.id);
        (audio.map(|track| track.id), tracks)
    }

    fn on_sid_change(&mut self, mpv: &MpvHandle) {
        if self.search.slot() == "sid" && !self.search.current(mpv.get_property_i64("sid")) {
            self.search.invalidate();
            self.worker.cancel_subtitle_search();
        }
        self.on_sub_slot_change(mpv);
    }

    fn on_sub_slot_change(&mut self, mpv: &MpvHandle) {
        let observed = SUB_SLOTS.map(|key| observed_slot(mpv, key));
        if self.subs_ready_for_file
            && self.file_loaded_at.is_some()
            && observed.iter().all(Option::is_some)
            && observed != self.sub_observed
        {
            let (audio, inventory) = Self::subtitle_snapshot(mpv);
            if audio == self.sub_audio
                && inventory == self.sub_inventory
                && observed
                    .iter()
                    .flatten()
                    .flatten()
                    .all(|id| inventory.iter().any(|t| t.id == *id))
            {
                if self.sub_observed.contains(&None) {
                    self.sub_observed = observed;
                    self.publish_telemetry(mpv);
                    return;
                }
                let ids = observed.map(Option::flatten);
                for (slot, id) in ids.into_iter().enumerate() {
                    if observed[slot] != self.sub_observed[slot] {
                        self.sub_pins[slot] = true;
                        self.continuity.record_sub(slot, id, &inventory);
                    }
                }
                if observed[0] != self.sub_observed[0] {
                    self.learn_primary_subtitle(mpv, ids[0]);
                }
                let write = subs_ctrl::SubtitleWrite { ids, failed: false };
                self.retry_selection =
                    subs_ctrl::RetrySelection::snapshot(mpv, write, self.sub_pins);
                self.sub_write = Some(write);
                self.sub_observed = observed;
                self.observe_external_timing(mpv, [false; 2]);
            }
        }
        // Inventory transitions are reconciled by their own observer before
        // updating the baseline; a native selection then sees stable metadata.
        self.publish_telemetry(mpv);
    }

    fn observe_external_timing(&mut self, mpv: &MpvHandle, force: [bool; 2]) {
        self.external_timing.observe(mpv, force);
        for (slot, key) in SUB_SLOTS.into_iter().enumerate() {
            if force[slot] || mpv.get_property_i64(key) != self.verified_sub_timing[slot] {
                self.verified_sub_timing[slot] = None;
            }
        }
    }

    fn learn_primary_subtitle(&mut self, mpv: &MpvHandle, id: Option<i64>) {
        if !self.cfg.subtitles.smart_subs || self.cfg.subtitles.slang.is_empty() {
            return;
        }
        let (audio, _, tracks) = subs_ctrl::parse_track_list(mpv);
        if let Some(track) = tracks.iter().find(|t| Some(t.id) == id) {
            self.sub_learner
                .on_user_sid_change(classify_audio(audio.as_ref()), track);
        }
    }

    fn on_aid_change(&mut self, mpv: &MpvHandle) {
        let previous = self.continuity.status;
        self.observe_audio_selection(mpv);
        if self.subs_ready_for_file
            && self.file_loaded_at.is_some()
            && Self::subtitle_snapshot(mpv).0 != self.sub_audio
        {
            self.apply_smart_subtitles(mpv);
            if self.cfg.subtitles.smart_subs || previous != self.continuity.status {
                self.publish_telemetry(mpv);
            }
        } else if previous != self.continuity.status {
            self.publish_telemetry(mpv);
        }
    }

    fn on_sub_inventory_change(&mut self, mpv: &MpvHandle) {
        let previous_continuity = self.continuity.status;
        self.observe_audio_selection(mpv);
        let search_id = mpv.get_property_i64(self.search.slot());
        if self.search.track_id() > 0
            && !self.search.matches_identity(
                search_id,
                search_id
                    .and_then(|id| search_state::SourceIdentity::capture(mpv, id))
                    .as_ref(),
            )
        {
            self.invalidate_changed_search(mpv);
        }
        let (audio, inventory) = Self::subtitle_snapshot(mpv);
        if audio == self.sub_audio && inventory == self.sub_inventory {
            if previous_continuity != self.continuity.status {
                self.publish_telemetry(mpv);
            }
            return;
        }
        let audio_changed = audio != self.sub_audio;
        let old_dual = self.dual_available;
        // Removed tracks cannot remain pinned. Explicitly pinned Off is
        // represented by a missing id and stays pinned.
        for (slot, pinned) in self.sub_pins.iter_mut().enumerate() {
            if *pinned
                && self.sub_observed[slot].flatten().is_some_and(|id| {
                    inventory.iter().find(|t| t.id == id)
                        != self.sub_inventory.iter().find(|t| t.id == id)
                        || !inventory.iter().any(|t| t.id == id)
                })
            {
                *pinned = false;
                if matches!(
                    self.continuity.sub_status(slot),
                    TrackStatus::Carried | TrackStatus::Manual
                ) {
                    self.continuity
                        .set_sub_status(slot, TrackStatus::Unavailable);
                }
            }
        }
        let continuity_changed = self.reconcile_subtitle_choices(mpv);
        self.refresh_dual_available(mpv);
        let missing_primary = self.sub_write.is_none_or(|w| {
            w.ids[0].is_none() || w.ids[0].is_some_and(|id| !inventory.iter().any(|t| t.id == id))
        });
        let changed_selected = self.sub_write.is_some_and(|w| {
            w.ids.iter().enumerate().any(|(slot, id)| {
                !self.sub_pins[slot]
                    && id.is_some_and(|id| {
                        inventory.iter().find(|t| t.id == id)
                            != self.sub_inventory.iter().find(|t| t.id == id)
                    })
            })
        });
        let missing_secondary = self.sub_mode == SubtitleMode::Dual
            && self.sub_write.is_some_and(|w| {
                w.ids[1].is_none()
                    || w.ids[1].is_some_and(|id| !inventory.iter().any(|t| t.id == id))
            });
        if self.cfg.subtitles.smart_subs
            && (audio_changed
                || continuity_changed
                || changed_selected
                || (missing_primary && !self.sub_pins[0])
                || (missing_secondary && !self.sub_pins[1] && self.dual_available))
        {
            self.apply_smart_subtitles(mpv);
        } else {
            self.sub_audio = audio;
            self.sub_inventory = inventory;
            self.sub_observed = SUB_SLOTS.map(|key| observed_slot(mpv, key));
            self.observe_external_timing(mpv, [false; 2]);
        }
        if old_dual != self.dual_available
            || continuity_changed
            || audio_changed
            || changed_selected
            || missing_primary
            || missing_secondary
            || previous_continuity != self.continuity.status
        {
            self.publish_telemetry(mpv);
        }
    }

    fn restore_file_properties(&mut self, mpv: &MpvHandle) {
        self.acoustics.end_file(mpv);
        mpv.restore_initial_properties(&[
            "glsl-shaders",
            "scale",
            "cscale",
            "dscale",
            "linear-downscaling",
            "deband",
            "sub-visibility",
            "secondary-sub-visibility",
            "force-media-title",
        ]);
        self.rebuffer.finish(mpv);
        cache_ctrl::restore_cache_properties(mpv);
    }

    fn on_end_file(&mut self, mpv: &MpvHandle) {
        self.live_media = None;
        self.pending_history_resume = None;
        let retained = self
            .retry_selection
            .as_ref()
            .map_or_else(Vec::new, |saved| saved.retained_paths(mpv));
        self.finder.reset(mpv, &retained);
        self.history.finish();
        self.persist_pending_history(mpv);
        self.file_loaded_at = None;
        let _ = mpv.set_property_string("user-data/neon/resume", "");
        self.gen_id = self.epochs.next_load();
        self.worker.advance_load(self.gen_id);
        self.moments.clear(mpv, self.gen_id);
        self.skip_request = None;
        self.aniskip_status = None;
        self.anilist.clear(mpv);
        self.skipdb_status = None;
        let _ = mpv.set_property_string("user-data/neon/lookup", "");
        let _ = mpv.set_property_string("user-data/neon/aniskip-episode-hint", "");
        let _ = mpv.set_property_string("user-data/neon/anilist-title-hint", "");
        let _ = mpv.set_property_string("user-data/neon/skipdb-lookup", "");
        self.sub_write = None;
        self.sub_observed = [None; 2];
        self.sub_audio = None;
        self.sub_inventory.clear();
        self.sub_pins = [false; 2];
        self.audio_inventory = None;
        self.audio_observed = None;
        self.continuity.suspend();
        self.verified_sub_timing = [None; 2];
        self.last_action_id = None;
        self.search.invalidate();
        self.worker.cancel_subtitle_search();
        self.comparison = None;
        let _ = mpv.set_property_string("user-data/neon/search_results", "");
        self.played = None;
        self.active_plan = None;
        self.shader_issues.clear();
        self.workload_evidence = None;
        let _ = mpv.set_property_string("user-data/neon/workload", "");
        self.pending_resize_at = None;
        self.dual_available = false;
        self.subs_ready_for_file = false;
        self.skip.reset_after_file();
        let _ = mpv.set_property_string("user-data/neon/segments", "");
        publish(
            mpv,
            "user-data/neon/skip",
            &SkipTelemetry {
                generation: self.gen_id,
                revision: 0,
                active: false,
                label: String::new(),
                end_time: 0.0,
                token: None,
            },
        );
        self.active_cache = CacheDecision::inactive();
        self.refresh_history(mpv);
        self.publish_telemetry(mpv);
    }

    fn smooth_power_suspended(&self) -> bool {
        self.cfg.hardware.battery_guard
            && (self.governor.power_source() == neon_core::governor::PowerSource::Battery
                || self.pending_ac.is_some())
    }

    fn acoustic_path(&self, path: AudioPath) -> AudioPath {
        if self.file_loaded_at.is_none() && path == AudioPath::Pcm {
            AudioPath::Waiting
        } else {
            path
        }
    }

    fn reconcile_audio_controls(&mut self, mpv: &MpvHandle) -> bool {
        let previous = self.acoustics.evidence(mpv);
        let old_error = self.acoustics.error();
        let path = AudioPath::detect(mpv);
        let blocked = path.blocked();
        let changed = self.smooth_audio_blocked != blocked;
        if changed {
            self.smooth_audio_blocked = blocked;
            if self.smooth_pans {
                self.smooth_pans_error = quality_ctrl::configure_smooth_pans(
                    mpv,
                    !blocked && !self.smooth_power_suspended(),
                )
                .err();
                if let Some(reason) = self.smooth_pans_error {
                    mpv.show_text(reason, 1800);
                }
            }
        }
        self.acoustics
            .reconcile(mpv, self.acoustic_path(path), Instant::now());
        if self.acoustics.error() != old_error
            && let Some(reason) = self.acoustics.error()
        {
            mpv.show_text(reason, 1800);
        }
        changed || self.acoustics.evidence(mpv) != previous
    }

    fn resume_ac(&mut self, mpv: &MpvHandle) -> bool {
        if self.governor.power_source() != neon_core::governor::PowerSource::Ac
            || self.observed_power != neon_core::governor::PowerSource::Ac
            || self.pending_ac.take().is_none()
        {
            return false;
        }
        if self.smooth_pans {
            self.smooth_audio_blocked = AudioPath::detect(mpv).blocked();
            self.smooth_pans_error =
                quality_ctrl::configure_smooth_pans(mpv, !self.smooth_audio_blocked).err();
            if let Some(reason) = self.smooth_pans_error {
                mpv.show_text(reason, 1800);
            }
        }
        true
    }

    fn workload_hz(&mut self, mpv: &MpvHandle) -> Option<f64> {
        if quality_ctrl::picture_media(mpv) != state::PictureMedia::Moving
            || (self.workload.is_none() && self.battery_workload.is_none())
        {
            return None;
        }
        // The measured VF estimate can fluctuate. Retain the highest observed source cadence
        // for this file so a low-FPS stretch cannot re-promote a previously demanding plan.
        self.peak_fps = self.peak_fps.max(quality_ctrl::frame_rate(mpv));
        mpv.get_property_f64("speed")
            .map(|speed| self.peak_fps * speed)
            .filter(|hz| (1.0..=240.0).contains(hz))
    }

    fn refresh_quality_inputs(&mut self, mpv: &MpvHandle) {
        if self.file_loaded_at.is_none() {
            return;
        }
        let hz = self.workload_hz(mpv);
        let inputs = quality_ctrl::QualityInputs::read(mpv, hz);
        if self.last_quality_inputs.as_ref() != Some(&inputs)
            || self.shader_inventory.changed(self.config_dir.as_deref())
        {
            self.pressure = quality_ctrl::PlaybackPressure::default();
            self.governor
                .on_seek(self.elapsed_secs(), mpv.frame_drops());
            self.governor.record_headroom(self.elapsed_secs(), false);
            self.apply_quality_plan(mpv);
            self.publish_telemetry(mpv);
        }
    }

    fn quality_recovery_allowed(&self) -> bool {
        self.cfg.hardware.tier == TierSetting::Auto && self.shader_mode != ShaderMode::Purist
    }

    fn apply_quality_plan(&mut self, mpv: &MpvHandle) {
        let input = quality_ctrl::renderer_source_size(mpv);
        let output = quality_ctrl::image_size(mpv);
        let hz = self.workload_hz(mpv);
        self.last_quality_inputs = Some(quality_ctrl::QualityInputs::read(mpv, hz));
        let auto = self.quality_recovery_allowed();
        let dc = self.governor.power_source() == neon_core::governor::PowerSource::Battery
            && self.cfg.hardware.battery_guard;
        let profile = if dc {
            self.battery_workload.as_ref()
        } else {
            self.workload.as_ref()
        }
        .filter(|_| auto);
        let measure = |w: &neon_core::workload::Workload| {
            if mpv.get_property_string("current-vo").as_deref() != Some("gpu-next")
                || !quality_ctrl::calibration_renderer_matches(mpv, w)
            {
                return None;
            }
            if quality_ctrl::observed_renderer_source_size(mpv) != Some(input)
                || !w
                    .bit_depth
                    .renderer_formats()
                    .contains(&quality_ctrl::observed_renderer_pixel_format(mpv).as_str())
            {
                return None;
            }
            w.limit(input, output, hz?, &mpv.get_property_string("gpu-api")?)
        };
        let desired = |tier| {
            quality_ctrl::build_plan_with_assets(
                mpv,
                tier,
                self.shader_mode,
                self.cfg.video.deband_mode,
                self.manual_deband,
                |_| true,
            )
        };
        let status = |asset: &str| {
            self.shader_inventory
                .status(self.config_dir.as_deref(), asset)
        };
        let build = |tier| {
            quality_ctrl::build_plan_with_assets(
                mpv,
                tier,
                self.shader_mode,
                self.cfg.video.deband_mode,
                self.manual_deband,
                |asset| status(asset) == neon_core::shader_assets::ShaderStatus::Verified,
            )
        };
        let requested_tier = self.cfg.effective_tier();
        let requested = build(requested_tier);
        let no_optional_work = auto
            && !dc
            && requested.shaders.is_empty()
            && quality_ctrl::optional_shader_work(mpv, self.shader_mode) == Some(false);
        let select = |available: bool| {
            if no_optional_work {
                None
            } else {
                profile
                    .into_iter()
                    .flat_map(neon_core::workload::Workload::measurements)
                    .filter_map(|record| {
                        let tier = measure(record)?;
                        let plan = if available {
                            build(tier)
                        } else {
                            desired(tier)
                        };
                        let supported = plan
                            .shaders
                            .iter()
                            .filter(|shader| {
                                record.qualified_automatic_shader(
                                    tier,
                                    shader,
                                    self.calibration_device.as_ref(),
                                )
                            })
                            .count();
                        let complete = supported == desired(tier).shaders.len();
                        (tier <= neon_core::config::HardwareTier::Lite
                            || (supported > 0 && (record.mode.allows_subset() || complete)))
                            .then_some((record, tier, complete, supported))
                    })
                    .max_by_key(|(_, tier, complete, supported)| {
                        (*supported > 0, *complete, *supported, *tier)
                    })
            }
        };
        let ideal = select(false);
        let selected = select(true);
        let custom_filters = auto
            && !dc
            && !mpv.automatic_allowed("glsl-shaders")
            && (mpv.explicit_option("glsl-shaders")
                || mpv.get_property_string("glsl-shaders").is_some());
        let mut evidence = if custom_filters {
            WorkloadEvidence {
                limit: None,
                source: state::WorkloadSource::CustomFilters,
            }
        } else if no_optional_work {
            WorkloadEvidence {
                limit: None,
                source: state::WorkloadSource::NoShaderWork,
            }
        } else {
            WorkloadEvidence::from_measurement(
                selected.as_ref().map(|(_, tier, _, _)| *tier),
                profile.is_some() || auto,
                dc,
                !auto,
            )
        };
        self.governor
            .set_battery_limit(if dc { evidence.limit } else { None });
        if let Some(cap) = self.pending_ac {
            evidence.hold_at(cap);
        }
        self.governor
            .set_workload(if dc { None } else { evidence.limit });
        let actual_tier = self.governor.current_tier();
        let desired_tier = if selected
            .as_ref()
            .is_some_and(|(_, tier, _, _)| actual_tier < *tier)
        {
            actual_tier
        } else {
            ideal
                .as_ref()
                .map_or(actual_tier, |(_, tier, _, _)| (*tier).min(requested_tier))
        };
        self.shader_issues = desired(desired_tier)
            .shaders
            .into_iter()
            .filter_map(|asset| {
                let status = status(&asset);
                (status != neon_core::shader_assets::ShaderStatus::Verified).then(|| {
                    state::ShaderIssue {
                        asset: asset.rsplit('/').next().unwrap_or(&asset).into(),
                        status,
                    }
                })
            })
            .collect();
        if !self.shader_issues.is_empty() && evidence.source == state::WorkloadSource::Calibrated {
            evidence.source = state::WorkloadSource::MeasuredSubset;
        }
        let mut plan = if actual_tier == requested_tier {
            requested
        } else {
            build(actual_tier)
        };
        if auto {
            let before = plan.shaders.len();
            plan.shaders.retain(|asset| {
                selected.as_ref().is_some_and(|(record, _, _, _)| {
                    record.qualified_automatic_shader(
                        actual_tier,
                        asset,
                        self.calibration_device.as_ref(),
                    )
                })
            });
            if before != plan.shaders.len() {
                plan.linear_downscaling = true;
                if evidence.source == state::WorkloadSource::Calibrated {
                    evidence.source = state::WorkloadSource::MeasuredSubset;
                }
            }
        }
        self.workload_evidence = self.file_loaded_at.is_some().then_some(evidence);
        let _ = mpv.set_property_string(
            "user-data/neon/workload",
            self.workload_evidence
                .and_then(|workload| workload.limit)
                .map_or("", |tier| tier.as_str()),
        );
        self.plan_since = Instant::now();
        if self.comparison.is_none() {
            quality_ctrl::apply_plan_to_mpv(mpv, &plan);
        }
        self.active_plan = Some(plan);
    }

    fn apply_smart_cache(&mut self, mpv: &MpvHandle, is_network: bool) {
        let target =
            cache_ctrl::compute_target(mpv, &self.cfg.cache, self.system_ram_mib, is_network);
        self.apply_cache_decision(mpv, target.clone());
        self.rebuffer
            .configure(mpv, is_network && self.active_cache.active);
        self.cache_readjust.start(if self.active_cache.active {
            target
        } else {
            CacheDecision::inactive()
        });
    }

    fn apply_cache_decision(&mut self, mpv: &MpvHandle, decision: CacheDecision) {
        let requested = decision.active;
        let applied =
            cache_ctrl::apply_decision(mpv, &self.cfg.cache, self.system_ram_mib, decision);
        if !applied.active {
            self.rebuffer.finish(mpv);
            self.cache_readjust.start(CacheDecision::inactive());
            if requested {
                mpv.show_text("Adaptive cache could not be verified", 1800);
            }
        }
        self.active_cache = applied;
    }

    fn check_cache_ownership(&mut self, mpv: &MpvHandle) {
        if self.active_cache.active && !cache_ctrl::still_applied(mpv, &self.active_cache) {
            self.apply_cache_decision(mpv, CacheDecision::inactive());
            mpv.show_text("Adaptive cache released · Manual or changed settings", 1800);
            self.publish_telemetry(mpv);
        }
    }

    fn subtitle_options(&self) -> neon_core::subs::scorer::SelectionOptions {
        neon_core::subs::scorer::SelectionOptions {
            always_dialogue: self.cfg.subtitles.always_dialogue,
            prefer_accessibility: self.cfg.subtitles.prefer_accessibility,
            allow_translation_second: self.cfg.subtitles.allow_translation_second,
            dubtitles_only: self.cfg.subtitles.dubtitles_only,
        }
    }

    fn refresh_dual_available(&mut self, mpv: &MpvHandle) {
        self.dual_available = subs_ctrl::refresh_dual_available(
            mpv,
            &self.sub_learner,
            &self.cfg.subtitles.slang,
            &self.subtitle_options(),
        );
    }

    fn apply_smart_subtitles(&mut self, mpv: &MpvHandle) {
        (self.sub_audio, self.sub_inventory) = Self::subtitle_snapshot(mpv);
        if !self.cfg.subtitles.smart_subs
            || (self.cfg.subtitles.slang.is_empty() && self.sub_mode != SubtitleMode::Off)
        {
            self.sub_write = None;
            self.sub_observed = SUB_SLOTS.map(|key| observed_slot(mpv, key));
            self.observe_external_timing(mpv, [false; 2]);
            self.refresh_dual_available(mpv);
            return;
        }
        let options = self.subtitle_options();
        let (dual, write) = subs_ctrl::apply_smart_subtitles(
            mpv,
            self.sub_mode,
            &mut self.sub_learner,
            &self.cfg.subtitles.slang,
            self.sub_pins,
            &options,
        );
        self.dual_available = dual;
        self.sub_write = Some(write);
        self.sub_observed = SUB_SLOTS.map(|key| observed_slot(mpv, key));
        self.observe_external_timing(mpv, [false; 2]);
        // Automatic inventory changes may be demuxer teardown, including a
        // partial track list. Only verified user choices refresh the snapshot.
    }

    fn request_sub_mode(&mut self, mpv: &MpvHandle, mode: SubtitleMode, announce: bool) {
        if !self.cfg.subtitles.smart_subs {
            mpv.show_text("Automatic subtitles disabled in settings", 1200);
            return;
        }
        let delegated = self.cfg.subtitles.slang.is_empty();
        if delegated && mode == SubtitleMode::Dual {
            mpv.show_text("Dual needs preferred subtitle languages", 1500);
            return;
        }
        self.finder
            .cancel_active(mpv, self.gen_id, "Subtitle selection changed");
        self.sub_pins = [false; 2];
        self.retry_selection = None;
        self.continuity.clear_subs();
        let restore_mpv = delegated && mode == SubtitleMode::Primary;
        self.sub_mode = mode;
        if self.file_loaded_at.is_none() {
            if restore_mpv {
                let _ = mpv.set_property_string("options/sid", "auto");
                if !explicit_option(mpv, "sub-visibility") {
                    let _ = mpv.set_property_string("options/sub-visibility", "yes");
                }
                let _ = mpv.set_property_string("options/secondary-sid", "no");
            }
            if announce {
                mpv.show_text(
                    match mode {
                        SubtitleMode::Primary => "Primary subtitles for next file",
                        SubtitleMode::Dual => "Dual subtitles for next file",
                        SubtitleMode::Off => "Subtitles off for next file",
                    },
                    1200,
                );
            }
            self.publish_telemetry(mpv);
            return;
        }
        let mut restored = true;
        if restore_mpv {
            restored &= mpv.set_property_string("secondary-sid", "no") >= 0;
            if !explicit_option(mpv, "secondary-sub-visibility") {
                restored &= mpv.set_property_string("secondary-sub-visibility", "no") >= 0;
            }
            restored &= mpv.set_property_string("sid", "auto") >= 0;
            if !explicit_option(mpv, "sub-visibility") {
                restored &= mpv.set_property_string("sub-visibility", "yes") >= 0;
            }
        }
        self.apply_smart_subtitles(mpv);
        let ids = [
            mpv.get_property_i64("sid"),
            mpv.get_property_i64("secondary-sid"),
        ];
        let visible = [
            mpv.get_property_flag("sub-visibility"),
            mpv.get_property_flag("secondary-sub-visibility"),
        ];
        let status = self
            .sub_write
            .map(|w| w.observed_status(mpv, ids, visible, true, self.sub_pins));
        let failed =
            !restored || status.is_some_and(|s| !matches!(s, "applied" | "custom_visibility"));
        let message = if failed {
            "Subtitle selection not applied"
        } else if status == Some("custom_visibility") {
            "Subtitle visibility controlled by custom settings"
        } else if delegated && mode == SubtitleMode::Primary {
            "Subtitles: mpv language selection"
        } else {
            match (mode, ids) {
                (SubtitleMode::Off, [None, None]) => "Subtitles: Off",
                (SubtitleMode::Dual, [Some(_), Some(_)]) => "Subtitles: Dual",
                (SubtitleMode::Dual, [Some(_), None]) | (SubtitleMode::Dual, [None, Some(_)]) => {
                    "Dual · only one eligible track"
                }
                (_, [None, None]) => "No eligible subtitle track",
                _ => "Subtitles: Primary",
            }
        };
        if announce || failed {
            mpv.show_text(message, 1200);
        }
        self.publish_telemetry(mpv);
    }

    fn refresh_skip_intervals(&mut self, mpv: &MpvHandle) {
        if !self.cfg.skip.enabled || self.file_loaded_at.is_none() {
            return;
        }
        let duration = mpv.get_property_f64("duration").unwrap_or_default();
        let chapters = quality_ctrl::parse_chapters(mpv);
        let previous = self.skip.community_summary();
        if self.skip.refresh_chapters(chapters.as_deref(), duration) {
            self.skip.publish_catalog(mpv, self.gen_id);
            if let Some((source, count)) = previous
                && self
                    .skip
                    .community_summary()
                    .is_none_or(|(current, n)| current != source || n < count)
            {
                match source {
                    SegmentSource::AniSkip => self.set_aniskip_status(
                        mpv,
                        "AniSkip markers changed with chapter data",
                        false,
                    ),
                    SegmentSource::SkipDb => self.set_skipdb_status(
                        mpv,
                        "SkipDB markers changed with chapter data",
                        false,
                    ),
                    SegmentSource::Chapter => (),
                }
            }
        }
        let available = self.can_lookup_segments(mpv);
        let capability = if available {
            self.gen_id.to_string()
        } else {
            String::new()
        };
        for property in ["user-data/neon/skipdb-lookup", "user-data/neon/lookup"] {
            if mpv
                .get_property_json(property)
                .as_ref()
                .and_then(serde_json::Value::as_str)
                != Some(capability.as_str())
            {
                let _ = mpv.set_property_string(property, &capability);
            }
        }
        let episode = if available {
            mpv.get_property_string("path")
                .filter(|path| !cache_ctrl::is_network_path(path) && !path.contains("://"))
                .and_then(|path| parse_anime_episode(&path))
        } else {
            None
        };
        let episode_hint = episode
            .as_ref()
            .map(|item| format!("{}:{}", self.gen_id, item.episode))
            .unwrap_or_default();
        if mpv
            .get_property_string("user-data/neon/aniskip-episode-hint")
            .as_deref()
            != Some(&episode_hint)
        {
            let _ = mpv.set_property_string("user-data/neon/aniskip-episode-hint", &episode_hint);
        }
        let title_hint = episode
            .and_then(|item| {
                anilist::query_title(&item.season.map_or(item.title.clone(), |season| {
                    format!("{} Season {}", item.title, season)
                }))
            })
            .unwrap_or_default();
        if mpv
            .get_property_string("user-data/neon/anilist-title-hint")
            .as_deref()
            != Some(title_hint.as_str())
        {
            let _ = mpv.set_property_string("user-data/neon/anilist-title-hint", &title_hint);
        }
        if available
            && self.aniskip_status.is_none()
            && self.skip_request.is_none()
            && self.skip.community_summary().is_none()
            && self.skip.missing_theme()
            && self
                .active_plan
                .as_ref()
                .is_some_and(|p| p.content_kind == ContentKind::Anime)
        {
            self.set_aniskip_status(mpv, "Find title on AniList or enter MAL ID", false);
        }
    }

    fn verified_single_edition(mpv: &MpvHandle) -> bool {
        mpv.get_property_json("edition-list")
            .is_some_and(|list| list.as_array().is_some_and(|editions| editions.len() <= 1))
            && mpv.get_property_i64("editions").is_none_or(|n| n <= 1)
    }

    fn can_lookup_segments(&self, mpv: &MpvHandle) -> bool {
        self.allow_online_segments
            && self.cfg.skip.enabled
            && self.cfg.skip.aniskip
            && self.file_loaded_at.is_some()
            && self.skip.chapters_available()
            && Self::verified_single_edition(mpv)
            && mpv
                .get_property_f64("duration")
                .is_some_and(|duration| duration.is_finite() && duration > 0.)
    }

    fn lookup_themes(&mut self, mpv: &MpvHandle, mal_id: u64, episode: u32) {
        let duration_secs = mpv.get_property_f64("duration").unwrap_or_default();
        if !self.can_lookup_segments(mpv)
            || !(1..=4999).contains(&episode)
            || !(1..=99_999_999).contains(&mal_id)
        {
            mpv.show_text("AniSkip unavailable for this file", 1500);
            return;
        }
        if self
            .skip_request
            .as_ref()
            .is_some_and(|request| request.provider == SkipProvider::AniSkip)
        {
            mpv.show_text("AniSkip lookup already running", 1500);
            return;
        }
        let gen_id = self.epochs.next_request();
        if self.worker.send(WorkerTask::LookupAniSkip {
            gen_id,
            mal_id,
            episode,
            duration_secs,
        }) {
            self.begin_skip_request(
                mpv,
                SkipRequest {
                    id: gen_id,
                    provider: SkipProvider::AniSkip,
                    duration: duration_secs,
                    started: Instant::now(),
                },
            );
            self.set_aniskip_status(mpv, "Checking AniSkip", true);
        } else if self.skip_request.is_none() {
            self.set_aniskip_status(mpv, "AniSkip lookup busy", true);
        } else {
            mpv.show_text("AniSkip lookup busy", 1400);
        }
    }

    fn begin_skip_request(&mut self, mpv: &MpvHandle, request: SkipRequest) {
        let provider = request.provider;
        if let Some(previous) = self.skip_request.replace(request)
            && previous.provider != provider
        {
            match previous.provider {
                SkipProvider::AniSkip => {
                    self.set_aniskip_status(mpv, "AniSkip lookup superseded", false)
                }
                SkipProvider::SkipDb => {
                    self.set_skipdb_status(mpv, "SkipDB lookup superseded", false)
                }
            }
        }
    }

    fn lookup_skipdb(&mut self, mpv: &MpvHandle, title: neon_core::skip::skipdb::Title) {
        let duration = mpv.get_property_f64("duration").unwrap_or_default();
        if !self.can_lookup_segments(mpv) {
            mpv.show_text("SkipDB unavailable for this file", 1500);
            return;
        }
        if self
            .skip_request
            .as_ref()
            .is_some_and(|r| r.provider == SkipProvider::SkipDb)
        {
            mpv.show_text("SkipDB lookup already running", 1500);
            return;
        }
        let id = self.epochs.next_request();
        if self.worker.send(WorkerTask::LookupSkipDb {
            gen_id: id,
            title,
            duration_secs: duration,
        }) {
            self.begin_skip_request(
                mpv,
                SkipRequest {
                    id,
                    provider: SkipProvider::SkipDb,
                    duration,
                    started: Instant::now(),
                },
            );
            self.set_skipdb_status(mpv, "Checking SkipDB", true);
        } else {
            self.set_skipdb_status(mpv, "SkipDB lookup busy", true);
        }
    }

    fn set_skipdb_status(&mut self, mpv: &MpvHandle, status: &'static str, announce: bool) {
        self.skipdb_status = Some(status);
        if announce {
            mpv.show_text(status, 1800);
        }
        self.publish_telemetry(mpv);
    }

    fn finish_skipdb(
        &mut self,
        mpv: &MpvHandle,
        request: &SkipRequest,
        result: Result<neon_core::skip::skipdb::Report, &'static str>,
    ) {
        let status = match result {
            Err(error) => error,
            Ok(report) => {
                let duration = mpv.get_property_f64("duration").unwrap_or_default();
                if !duration.is_finite()
                    || (duration - request.duration).abs() > 1.
                    || !Self::verified_single_edition(mpv)
                {
                    "Media changed; SkipDB lookup discarded"
                } else if let Some(chapters) = quality_ctrl::parse_chapters(mpv)
                    .filter(|c| neon_core::skip::valid_chapter_timeline(c, duration))
                {
                    self.skip.refresh_chapters(Some(&chapters), duration);
                    let total = report.markers.len();
                    let accepted = self
                        .skip
                        .replace_skipdb(report.markers, duration, &chapters);
                    self.skip.publish_catalog(mpv, self.gen_id);
                    if accepted > 0 {
                        if accepted < total || report.uncertain > 0 {
                            "SkipDB markers updated; some omitted"
                        } else {
                            "SkipDB markers updated"
                        }
                    } else if report.uncertain > 0 {
                        "SkipDB has no safe exact matches"
                    } else if total == 0 && report.confirmed_absent == 4 {
                        "SkipDB confirms no skip segments"
                    } else {
                        "No usable SkipDB markers"
                    }
                } else {
                    self.skip.refresh_chapters(None, duration);
                    self.skip.publish_catalog(mpv, self.gen_id);
                    "Chapter data unavailable"
                }
            }
        };
        self.set_skipdb_status(mpv, status, true);
    }

    fn set_aniskip_status(&mut self, mpv: &MpvHandle, status: &'static str, announce: bool) {
        self.aniskip_status = Some(status);
        if announce {
            mpv.show_text(status, 1800);
        }
        self.publish_telemetry(mpv);
    }

    fn finish_aniskip(
        &mut self,
        mpv: &MpvHandle,
        request: &SkipRequest,
        result: Result<Vec<neon_core::skip::SkipInterval>, &'static str>,
    ) {
        let status = match result {
            Err(error) => {
                eprintln!("neon: {error}");
                error
            }
            Ok(intervals) => {
                let duration = mpv.get_property_f64("duration").unwrap_or_default();
                if !duration.is_finite()
                    || (duration - request.duration).abs() > 1.
                    || !Self::verified_single_edition(mpv)
                {
                    "Media changed; AniSkip lookup discarded"
                } else {
                    let chapters = quality_ctrl::parse_chapters(mpv);
                    if let Some(chapters) = chapters.filter(|chapters| {
                        neon_core::skip::valid_chapter_timeline(chapters, duration)
                    }) {
                        self.skip.refresh_chapters(Some(&chapters), duration);
                        let updated = self.skip.replace_remote(intervals, duration, &chapters);
                        self.skip.publish_catalog(mpv, self.gen_id);
                        if updated {
                            "Skip times updated"
                        } else {
                            "No usable skip times"
                        }
                    } else {
                        self.skip.refresh_chapters(None, duration);
                        self.skip.publish_catalog(mpv, self.gen_id);
                        "Chapter data unavailable"
                    }
                }
            }
        };
        self.set_aniskip_status(mpv, status, true);
    }

    fn select_sub(&mut self, mpv: &MpvHandle, slot: usize, id: i64) {
        self.finder
            .cancel_active(mpv, self.gen_id, "Subtitle selection changed");
        self.apply_sub_selection(mpv, slot, id);
    }

    fn remove_external_sub(&mut self, mpv: &MpvHandle, id: i64, identity: &str) {
        if !subs_ctrl::selection_identity_matches(mpv, "sub", id, identity)
            || !subs_ctrl::parse_track_list(mpv)
                .2
                .iter()
                .any(|track| track.id == id && track.external)
        {
            mpv.show_text("Subtitle track changed", 1600);
            return;
        }
        let before = SUB_SLOTS.map(|key| observed_slot(mpv, key));
        if before.contains(&None) {
            mpv.show_text("Could not verify current track selection", 1600);
            return;
        }
        if mpv.command(&["sub-remove", &id.to_string()]) < 0
            || mpv.get_property_json("track-list").is_none_or(|inventory| {
                inventory.as_array().is_none_or(|tracks| {
                    tracks.iter().any(|track| {
                        track["type"].as_str() == Some("sub") && track["id"].as_i64() == Some(id)
                    })
                })
            })
        {
            mpv.show_text("Could not remove subtitle track", 1600);
            return;
        }
        let mut applied = true;
        for (slot, old) in before.into_iter().enumerate() {
            if old.flatten() == Some(id) {
                self.finder
                    .cancel_active(mpv, self.gen_id, "Subtitle selection changed");
                self.worker.cancel_discovery();
                applied &= self.apply_sub_selection(mpv, slot, 0);
            }
        }
        self.finder.catalog(mpv, self.gen_id);
        self.on_sub_inventory_change(mpv);
        self.publish_telemetry(mpv);
        if applied {
            mpv.show_text("Subtitle removed from this file", 1400);
        }
    }

    fn apply_sub_selection(&mut self, mpv: &MpvHandle, slot: usize, id: i64) -> bool {
        let before = SUB_SLOTS.map(|key| observed_slot(mpv, key));
        let visibility = ["sub-visibility", "secondary-sub-visibility"];
        let before_visible = visibility.map(|key| mpv.get_property_flag(key));
        let (_, before_inventory) = Self::subtitle_snapshot(mpv);
        let old_pins = self.sub_pins;
        if let Some(mut write) =
            subs_ctrl::manual(mpv, slot, (id > 0).then_some(id), &mut self.sub_pins)
        {
            let observed = SUB_SLOTS.map(|key| observed_slot(mpv, key));
            let verified = !write.failed && observed == write.ids.map(Some);
            if verified {
                let (_, _, tracks) = subs_ctrl::parse_track_list(mpv);
                for i in 0..2 {
                    if i == slot || (before[i] != observed[i] && self.sub_pins[i]) {
                        self.continuity.record_sub(i, write.ids[i], &tracks);
                    }
                }
                self.retry_selection =
                    subs_ctrl::RetrySelection::snapshot(mpv, write, self.sub_pins);
                // Reconcile this verified selection with the inventory that
                // already includes the new track, before a delayed notification.
                (self.sub_audio, self.sub_inventory) = Self::subtitle_snapshot(mpv);
                self.refresh_dual_available(mpv);
                self.observe_external_timing(mpv, [slot == 0, slot == 1]);
                if slot == 0 || before[0] != observed[0] {
                    self.learn_primary_subtitle(mpv, write.ids[0]);
                }
            } else {
                let after_visible = visibility.map(|key| mpv.get_property_flag(key));
                let (audio, inventory) = Self::subtitle_snapshot(mpv);
                let unchanged: [bool; 2] = std::array::from_fn(|i| {
                    before[i].is_some()
                        && before[i] == observed[i]
                        && before_visible[i].is_some()
                        && before_visible[i] == after_visible[i]
                        && before[i].flatten().is_none_or(|id| {
                            let old = before_inventory.iter().find(|track| track.id == id);
                            old.is_some() && old == inventory.iter().find(|track| track.id == id)
                        })
                });
                self.sub_pins = std::array::from_fn(|i| old_pins[i] && unchanged[i]);
                if self
                    .retry_selection
                    .as_mut()
                    .is_some_and(|saved| !saved.retain_unchanged(mpv, self.sub_pins))
                {
                    self.retry_selection = None;
                }
                for i in 0..2 {
                    if old_pins[i] && !unchanged[i] {
                        self.continuity.clear_sub(i);
                        self.continuity.set_sub_status(i, TrackStatus::Failed);
                    }
                }
                if !self.sub_pins[slot] {
                    self.continuity.set_sub_status(slot, TrackStatus::Failed);
                }
                self.sub_audio = audio;
                self.sub_inventory = inventory;
                self.refresh_dual_available(mpv);
                self.observe_external_timing(mpv, unchanged.map(|same| !same));
                write.failed = true;
                mpv.show_text("Subtitle selection not applied", 1500);
            }
            self.sub_write = Some(write);
            self.sub_observed = observed;
            self.publish_telemetry(mpv);
            return verified;
        }
        false
    }

    fn fixed_track_option(value: &str) -> bool {
        value == "no" || value.parse::<i64>().is_ok_and(|id| id > 0)
    }

    fn commandline_track_option(mpv: &MpvHandle, key: &str) -> Option<String> {
        (mpv.get_property_flag(&format!("option-info/{key}/set-from-commandline")) == Some(true)
            && mpv.get_property_flag(&format!("option-info/{key}/set-locally")) != Some(true))
        .then(|| mpv.get_property_string(&format!("options/{key}")))
        .flatten()
        .filter(|value| Self::fixed_track_option(value))
    }

    fn explicit_track_option(mpv: &MpvHandle, key: &str) -> Option<String> {
        explicit_option(mpv, key)
            .then(|| mpv.get_property_string(&format!("options/{key}")))
            .flatten()
            .filter(|value| Self::fixed_track_option(value))
    }

    fn reconcile_explicit_subtitles(&mut self, mpv: &MpvHandle) {
        let (_, _, tracks) = subs_ctrl::parse_track_list(mpv);
        for (i, slot) in SUB_SLOTS.into_iter().enumerate() {
            if self.sub_pins[i] {
                continue;
            }
            let Some(value) = self.explicit_subtitles[i].as_deref() else {
                continue;
            };
            let target = value.parse::<i64>().ok();
            let status = if target.is_some_and(|id| !tracks.iter().any(|track| track.id == id)) {
                TrackStatus::Unavailable
            } else if i == 1
                && target.is_some()
                && self.sub_pins[0]
                && observed_slot(mpv, SUB_SLOTS[0]) == Some(target)
            {
                TrackStatus::Ambiguous
            } else {
                let other = SUB_SLOTS[1 - i];
                let conflict = target.is_some() && observed_slot(mpv, other) == Some(target);
                let released = !conflict
                    || (!self.sub_pins[1 - i]
                        && mpv.set_property_string(&format!("file-local-options/{other}"), "no")
                            >= 0
                        && observed_slot(mpv, other) == Some(None));
                if released
                    && (observed_slot(mpv, slot) == Some(target)
                        || (mpv.set_property_string(&format!("file-local-options/{slot}"), value)
                            >= 0
                            && observed_slot(mpv, slot) == Some(target)))
                {
                    self.sub_pins[i] = true;
                    TrackStatus::Explicit
                } else {
                    TrackStatus::Failed
                }
            };
            self.continuity.set_sub_status(i, status);
        }
    }

    fn set_audio_selection(mpv: &MpvHandle, target: Option<i64>) -> bool {
        let value = target.map_or_else(|| "no".into(), |id| id.to_string());
        mpv.set_property_string("file-local-options/aid", &value) >= 0
            && observed_slot(mpv, "aid") == Some(target)
    }

    fn reset_audio_selection(mpv: &MpvHandle) -> bool {
        mpv.get_property_string("options/aid").as_deref() == Some("auto")
            || (mpv.set_property_string("file-local-options/aid", "auto") >= 0
                && mpv.get_property_string("options/aid").as_deref() == Some("auto"))
    }

    fn fresh_audio_observation(&mut self, mpv: &MpvHandle) {
        self.audio_inventory = audio_candidates(mpv);
        self.audio_observed = observed_slot(mpv, "aid");
    }

    fn reconcile_audio(&mut self, mpv: &MpvHandle, reset: bool) {
        let tracks = audio_candidates(mpv);
        if let Some(value) = self.explicit_audio.as_deref()
            && self.continuity.status.audio != TrackStatus::Manual
        {
            let target = if value == "no" {
                Some(None)
            } else {
                value.parse::<i64>().ok().filter(|id| *id > 0).map(Some)
            };
            self.continuity.status.audio = match target {
                None => TrackStatus::Explicit,
                Some(id) if observed_slot(mpv, "aid") == Some(id) => TrackStatus::Explicit,
                Some(Some(id))
                    if !tracks
                        .as_ref()
                        .is_some_and(|items| items.iter().any(|track| track.id() == id)) =>
                {
                    TrackStatus::Unavailable
                }
                Some(id) if Self::set_audio_selection(mpv, id) => TrackStatus::Explicit,
                _ => TrackStatus::Failed,
            };
        } else if let Some(resolution) = tracks
            .as_ref()
            .and_then(|tracks| self.continuity.audio_resolution(tracks))
        {
            self.continuity.status.audio = match resolution {
                TrackResolution::Selected(target) if Self::set_audio_selection(mpv, target) => {
                    TrackStatus::Carried
                }
                TrackResolution::Selected(_) => TrackStatus::Failed,
                TrackResolution::Missing => TrackStatus::Unavailable,
                TrackResolution::Ambiguous => TrackStatus::Ambiguous,
            };
            if self.continuity.status.audio != TrackStatus::Carried
                && !Self::reset_audio_selection(mpv)
            {
                self.continuity.status.audio = TrackStatus::Failed;
            }
        } else if reset && !Self::reset_audio_selection(mpv) {
            self.continuity.status.audio = TrackStatus::Failed;
        }
        self.fresh_audio_observation(mpv);
    }

    fn observe_audio_selection(&mut self, mpv: &MpvHandle) {
        if !self.subs_ready_for_file || self.file_loaded_at.is_none() {
            return;
        }
        let inventory = audio_candidates(mpv);
        let actual = observed_slot(mpv, "aid");
        if inventory.is_some() && inventory == self.audio_inventory {
            if actual.is_some() && self.audio_observed.is_some() && actual != self.audio_observed {
                self.continuity
                    .record_audio(actual.flatten(), inventory.as_deref().unwrap_or_default());
            }
            self.audio_observed = actual;
        } else {
            let selected_changed = self.audio_observed != actual
                || self.audio_observed.flatten().is_some_and(|id| {
                    self.audio_inventory
                        .as_ref()
                        .and_then(|tracks| tracks.iter().find(|t| t.id() == id))
                        != inventory
                            .as_ref()
                            .and_then(|tracks| tracks.iter().find(|t| t.id() == id))
                });
            if inventory.is_some()
                && matches!(
                    self.continuity.status.audio,
                    TrackStatus::Manual | TrackStatus::Carried
                )
                && selected_changed
            {
                self.continuity.status.audio = TrackStatus::Unavailable;
            }
            self.audio_inventory = inventory;
            self.audio_observed = actual;
            if matches!(
                self.continuity.status.audio,
                TrackStatus::Carried
                    | TrackStatus::Unavailable
                    | TrackStatus::Ambiguous
                    | TrackStatus::Failed
            ) {
                self.reconcile_audio(mpv, false);
            }
        }
    }

    fn select_audio(&mut self, mpv: &MpvHandle, id: i64) {
        let Some(tracks) = audio_candidates(mpv) else {
            return;
        };
        let target = (id > 0).then_some(id);
        if !tracks.iter().any(|track| track.id() == id) && target.is_some() {
            return;
        }
        if Self::set_audio_selection(mpv, target) {
            self.continuity.record_audio(target, &tracks);
            self.fresh_audio_observation(mpv);
            self.apply_smart_subtitles(mpv);
        } else {
            self.continuity.status.audio = TrackStatus::Failed;
            mpv.show_text("Audio selection not applied", 1500);
        }
        self.publish_telemetry(mpv);
    }

    fn reconcile_subtitle_choices(&mut self, mpv: &MpvHandle) -> bool {
        let (_, _, tracks) = subs_ctrl::parse_track_list(mpv);
        let observed = SUB_SLOTS.map(|slot| observed_slot(mpv, slot));
        let mut desired = observed.map(Option::flatten);
        let mut plan = [false; 2];
        let mut preserve = [true; 2];
        for i in 0..2 {
            if self.explicit_subtitles[i].is_some()
                && self.continuity.sub_status(i) != TrackStatus::Manual
            {
                continue;
            }
            match self.continuity.sub_resolution(i, &tracks) {
                Some(TrackResolution::Selected(id)) if observed.iter().all(Option::is_some) => {
                    plan[i] = true;
                    desired[i] = id;
                    preserve[i] = self.sub_pins[i] && observed[i] == Some(id);
                }
                Some(TrackResolution::Selected(_)) => {
                    self.sub_pins[i] = false;
                    self.continuity.set_sub_status(i, TrackStatus::Failed);
                }
                Some(resolution @ (TrackResolution::Missing | TrackResolution::Ambiguous)) => {
                    self.sub_pins[i] = false;
                    let status = if resolution == TrackResolution::Ambiguous {
                        TrackStatus::Ambiguous
                    } else {
                        TrackStatus::Unavailable
                    };
                    self.continuity.set_sub_status(i, status);
                }
                None => {}
            }
        }
        if desired[0].is_some() && desired[0] == desired[1] {
            match plan {
                [true, true] => {
                    for i in 0..2 {
                        self.continuity.set_sub_status(i, TrackStatus::Ambiguous);
                        self.sub_pins[i] = false;
                    }
                    return false;
                }
                [true, false] | [false, true] => {
                    let slot = usize::from(plan[1]);
                    let other = 1 - slot;
                    if self.sub_pins[other] || self.explicit_subtitles[other].is_some() {
                        self.continuity.set_sub_status(slot, TrackStatus::Ambiguous);
                        self.sub_pins[slot] = false;
                        return false;
                    }
                    desired[other] = None;
                    preserve[other] = false;
                }
                _ => return false,
            }
        }
        if !plan.contains(&true) {
            return false;
        }
        if preserve == [true; 2] {
            for (i, planned) in plan.into_iter().enumerate() {
                if planned {
                    self.continuity.set_sub_status(i, TrackStatus::Carried);
                }
            }
            return false;
        }
        let write = subs_ctrl::write_slots(mpv, desired, preserve);
        let actual = SUB_SLOTS.map(|slot| observed_slot(mpv, slot));
        for i in 0..2 {
            if plan[i] {
                let verified = !write.failed
                    && actual[i] == Some(desired[i])
                    && (preserve[i]
                        || explicit_option(mpv, ["sub-visibility", "secondary-sub-visibility"][i])
                        || mpv
                            .get_property_flag(["sub-visibility", "secondary-sub-visibility"][i])
                            == Some(desired[i].is_some()));
                self.sub_pins[i] = verified;
                self.continuity.set_sub_status(
                    i,
                    if verified {
                        TrackStatus::Carried
                    } else {
                        TrackStatus::Failed
                    },
                );
            }
        }
        self.sub_write = Some(write);
        true
    }

    fn use_track_defaults(&mut self, mpv: &MpvHandle) {
        self.finder
            .cancel_active(mpv, self.gen_id, "Subtitle selection changed");
        self.continuity.clear();
        self.retry_selection = None;
        self.sub_mode = self.cfg.subtitles.default_mode;
        if let Some(value) = self.explicit_audio.as_deref() {
            self.continuity.status.audio = TrackStatus::Explicit;
            if mpv.set_property_string("file-local-options/aid", value) < 0 {
                self.continuity.status.audio = TrackStatus::Failed;
            }
        } else {
            self.audio_reset_on_load = true;
            if !Self::reset_audio_selection(mpv) {
                self.continuity.status.audio = TrackStatus::Failed;
            }
        }
        self.fresh_audio_observation(mpv);
        self.sub_pins = [false; 2];
        for (i, slot) in SUB_SLOTS.into_iter().enumerate() {
            let fallback = if i == 0 { "auto" } else { "no" };
            let value = self.explicit_subtitles[i].as_deref().unwrap_or(fallback);
            if self.explicit_subtitles[i].is_none() && mpv.set_property_string(slot, value) < 0 {
                self.continuity.set_sub_status(i, TrackStatus::Failed);
            }
            let visibility = ["sub-visibility", "secondary-sub-visibility"][i];
            if !explicit_option(mpv, visibility) {
                let value = if value == "no" { "no" } else { "yes" };
                if mpv.set_property_string(visibility, value) < 0 {
                    self.continuity.set_sub_status(i, TrackStatus::Failed);
                }
            }
        }
        self.reconcile_explicit_subtitles(mpv);
        self.sub_learner = SessionSubLearner::default();
        self.apply_smart_subtitles(mpv);
        self.publish_telemetry(mpv);
    }

    fn open_settings(&mut self, page: &str) -> Result<(), String> {
        if let Some(child) = self.settings_child.as_mut()
            && child.try_wait().map_err(|e| e.to_string())?.is_none()
        {
            return Ok(());
        }
        let dir = self
            .config_dir
            .as_deref()
            .filter(|dir| dir.is_absolute() && dir.join("neon.toml").is_file())
            .ok_or("Settings require an installed Neon configuration.")?;
        let root = if cfg!(windows) {
            if !dir
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("portable_config"))
            {
                return Err("Invalid portable configuration directory.".into());
            }
            dir.parent().ok_or("Missing install directory")?
        } else {
            dir
        };
        let manager = root.join(if cfg!(windows) { "neon.exe" } else { "neon" });
        state_io::open_read(&manager).map_err(|e| format!("Neon manager unavailable: {e}"))?;
        let mut command = neon_core::child_env::command(manager);
        command
            .arg("--dir")
            .arg(root)
            .args(["settings", "--page", page])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        self.settings_child = Some(command.spawn().map_err(|e| e.to_string())?);
        Ok(())
    }

    fn dispatch_client_message(&mut self, mpv: &MpvHandle, args: &[String], stale: bool) {
        if stale
            && args.first().is_some_and(|arg| {
                matches!(
                    arg.as_str(),
                    "neon-moment"
                        | "neon-history-seek"
                        | "neon-speed-toggle"
                        | "neon-speed-step"
                        | "neon-speed-set"
                        | "neon-deband-toggle"
                        | "neon-select-audio"
                        | "neon-track-scope"
                        | "neon-track-defaults"
                        | "neon-select-sub"
                        | "neon-remove-sub"
                        | "neon-find"
                        | "neon-toggle-full-dialogue"
                        | "neon-sub-mode-cycle"
                        | "neon-set-sub-mode"
                        | "neon-set-shader-mode"
                        | "neon-set-acoustics"
                        | "neon-toggle-smooth-pans"
                        | "neon-anilist-search"
                        | "neon-anilist-choose"
                        | "neon-lookup-episode"
                        | "neon-lookup-skipdb"
                        | "neon-skip-accept"
                        | "neon-skip-undo"
                        | "neon-segment-jump"
                        | "neon-ab-bypass"
                        | "neon-export-ab-clip"
                        | "neon-sub-search"
                )
            })
        {
            mpv.show_text("Playback changed", 1500);
            return;
        }
        self.handle_client_message(mpv, args);
    }

    fn handle_client_message(&mut self, mpv: &MpvHandle, args: &[String]) {
        let Some(cmd) = args.first().map(String::as_str) else {
            return;
        };
        if cmd == "neon-open-settings" {
            if let [_, page] = args
                && matches!(page.as_str(), "playback" | "about")
                && let Err(error) = self.open_settings(page)
            {
                eprintln!("neon: {error}");
                mpv.show_text("Could not open Neon Settings", 1800);
            }
            return;
        }
        if cmd == "neon-moment" {
            if self.file_loaded_at.is_some() {
                self.moments.handle(mpv, self.config_dir.as_deref(), args);
            }
            return;
        }
        if matches!(cmd, "neon-history-open" | "neon-history-restart") {
            let request = match args {
                [_, path, position, duration] | [_, path, position, duration, _] => position
                    .parse::<f64>()
                    .ok()
                    .zip(duration.parse::<f64>().ok())
                    .and_then(|(p, d)| {
                        ResumeRequest::new(
                            path.clone(),
                            p,
                            d,
                            args.get(4).filter(|id| !id.is_empty()).cloned(),
                        )
                    })
                    .map(|mut request| {
                        request.restart = cmd == "neon-history-restart";
                        request
                    }),
                _ => None,
            };
            if !self.history.save
                || !self.cfg.ui.show_recent
                || self.file_loaded_at.is_some()
                || mpv.get_property_flag("idle-active") != Some(true)
                || self.pending_history_resume.is_some()
            {
                mpv.show_text("Saved position unavailable", 1800);
                return;
            }
            if let (Some(request), Some(dir)) = (request, self.config_dir.as_deref())
                && Path::new(&request.path).is_file()
                && HistoryState::resume_requested(dir, &request, request.duration)
                    .is_ok_and(|position| position.is_some())
            {
                if mpv.command(&[
                    "loadfile",
                    &request.path,
                    "replace",
                    "-1",
                    "start=0,resume-playback=no",
                ]) >= 0
                {
                    self.pending_history_resume = Some(request);
                    return;
                }
                mpv.show_text("Could not open saved file", 1800);
            } else {
                mpv.show_text("Saved history changed or unavailable", 1800);
                self.refresh_history(mpv);
            }
            return;
        }
        if cmd == "neon-history-seek" {
            let expected = match args {
                [_, generation, position] | [_, generation, position, _]
                    if generation.parse::<u64>().ok() == Some(self.gen_id) =>
                {
                    position.parse::<f64>().ok().filter(|p| p.is_finite())
                }
                _ => None,
            };
            let Some(expected) = expected else {
                mpv.show_text("Saved position changed or unavailable", 1800);
                return;
            };
            let current = match (
                self.config_dir.as_deref(),
                mpv.get_property_string("path")
                    .and_then(|path| history::local_path(&path)),
                mpv.get_property_f64("duration"),
            ) {
                (Some(dir), Some(path), Some(duration))
                    if self.file_loaded_at.is_some()
                        && self.history.save
                        && mpv.get_property_flag("seekable") == Some(true)
                        && mpv.get_property_json("edition-list").is_some_and(|list| {
                            list.as_array().is_some_and(|editions| editions.len() <= 1)
                        }) =>
                {
                    HistoryState::resume_entry(dir, &path, duration)
                }
                _ => Ok(None),
            };
            match current {
                Ok(Some(entry))
                    if args
                        .get(3)
                        .filter(|id| !id.is_empty())
                        .map_or((expected - entry.time_pos).abs() < 0.001, |id| {
                            entry.record_id.as_ref() == Some(id)
                        }) =>
                {
                    if mpv.command(&["seek", &entry.time_pos.to_string(), "absolute+exact"]) < 0 {
                        mpv.show_text("Could not resume saved position", 1800);
                    } else {
                        self.skip.on_seek();
                    }
                }
                Ok(position) => {
                    let _ = mpv.set_property_string(
                        "user-data/neon/resume",
                        &position
                            .as_ref()
                            .map_or(0., |entry| entry.time_pos)
                            .to_string(),
                    );
                    let _ = mpv.set_property_string(
                        "user-data/neon/resume-id",
                        position
                            .as_ref()
                            .and_then(|e| e.record_id.as_deref())
                            .unwrap_or(""),
                    );
                    mpv.show_text("Saved position changed or unavailable", 1800);
                }
                Err(error) => {
                    self.observe_history_read(mpv, Some(error));
                    let _ = mpv.set_property_string("user-data/neon/resume", "0");
                    let _ = mpv.set_property_string("user-data/neon/resume-id", "");
                    mpv.show_text(error, 1800);
                }
            }
            return;
        }
        if cmd == "neon-history-forget" {
            if self.history.save
                && self.cfg.ui.show_recent
                && self.file_loaded_at.is_none()
                && mpv.get_property_flag("idle-active") == Some(true)
                && let Some(dir) = self.config_dir.as_deref()
            {
                let ok = match args {
                    [_, all] if all == "clear-confirmed" => HistoryState::forget(dir, None),
                    [_, path, time, duration] | [_, path, time, duration, _] => {
                        match (time.parse::<f64>(), duration.parse::<f64>()) {
                            (Ok(t), Ok(d)) if t.is_finite() && d.is_finite() => {
                                HistoryState::forget(
                                    dir,
                                    Some((
                                        path,
                                        t,
                                        d,
                                        args.get(4).filter(|id| !id.is_empty()).map(String::as_str),
                                    )),
                                )
                            }
                            _ => false,
                        }
                    }
                    _ => false,
                };
                if ok {
                    self.history.forget_pending(if args.len() >= 4 {
                        args.get(1).map(String::as_str)
                    } else {
                        None
                    });
                }
                self.refresh_history(mpv);
                if !ok {
                    mpv.show_text("History changed or busy", 1500);
                }
            }
            return;
        }
        if cmd == "neon-check-link" {
            let _ = mpv.set_property_string("user-data/neon/link", connectivity::hint());
            return;
        }
        self.last_action_id =
            neon_core::actions::find_action_by_message(cmd).map(|a| a.id.to_owned());
        match cmd {
            "neon-speed-toggle" | "neon-speed-step" | "neon-speed-set" => {
                let Some(cur) = mpv
                    .get_property_f64("speed")
                    .filter(|value| value.is_finite() && (0.01..=100.0).contains(value))
                else {
                    mpv.show_text("Speed change unavailable", 1500);
                    return;
                };
                let argument = args.get(1).and_then(|arg| arg.parse::<f64>().ok());
                let next = match cmd {
                    "neon-speed-toggle" => Some(self.prefs.planned_speed(cur)),
                    "neon-speed-step" => argument
                        .filter(|step| step.is_finite() && step.abs() <= 1.0)
                        .map(|step| (cur + step).clamp(0.01, 100.0)),
                    _ => {
                        argument.filter(|value| value.is_finite() && (0.01..=100.0).contains(value))
                    }
                };
                let Some(next) = next else {
                    mpv.show_text("Speed change unavailable", 1500);
                    return;
                };
                if AudioPath::detect(mpv) == AudioPath::Passthrough
                    && (cmd == "neon-speed-toggle" || next != 1.0)
                {
                    mpv.show_text("Unavailable during passthrough", 1500);
                    return;
                }
                if mpv.set_property_string("speed", &next.to_string()) >= 0
                    && let Some(observed) = mpv.get_property_f64("speed")
                    && (observed - next).abs() < 0.001
                {
                    if cmd == "neon-speed-toggle" {
                        self.prefs.remember_applied_reset(cur, observed);
                    }
                    mpv.show_text(&format!("Speed: {observed:.2}x"), 1200);
                } else {
                    mpv.show_text("Speed change unavailable", 1500);
                }
            }
            "neon-deband-toggle" => {
                if self.shader_mode == ShaderMode::Purist
                    || self.governor.current_tier() == neon_core::config::HardwareTier::Purist
                {
                    mpv.show_text("Deband disabled by Purist mode", 1200);
                    return;
                }
                if !mpv.automatic_allowed("deband") {
                    mpv.show_text("Deband controlled by custom settings", 1500);
                    return;
                }
                if self.comparison.as_ref().is_some_and(|state| !state.held) {
                    mpv.show_text("Comparison restoration pending", 1500);
                    return;
                }
                let cur = if self.comparison.is_some() {
                    self.active_plan.as_ref().is_some_and(|plan| plan.deband)
                } else if let Some(cur) = mpv.get_property_flag("deband") {
                    cur
                } else {
                    mpv.show_text("Deband change unavailable", 1500);
                    return;
                };
                let next = !cur;
                if self.comparison.is_none()
                    && (mpv.set_property_string("deband", if next { "yes" } else { "no" }) < 0
                        || mpv.get_property_flag("deband") != Some(next))
                {
                    mpv.show_text("Deband change unavailable", 1500);
                    return;
                }
                self.manual_deband = Some(next);
                if let Some(plan) = &mut self.active_plan {
                    plan.deband = next;
                }
                mpv.show_text(
                    match (self.comparison.is_some(), next) {
                        (true, true) => "Deband enabled after comparison",
                        (true, false) => "Deband disabled after comparison",
                        (false, true) => "Deband: ON",
                        (false, false) => "Deband: OFF",
                    },
                    1200,
                );
                self.publish_telemetry(mpv);
            }
            "neon-select-audio" if self.subs_ready_for_file => {
                if let [_, id, generation, rest @ ..] = args
                    && rest.len() <= 1
                    && generation.parse::<u64>() == Ok(self.gen_id)
                    && let Ok(id) = id.parse::<i64>()
                    && id >= 0
                {
                    if let Some(expected) = rest.first()
                        && !subs_ctrl::selection_identity_matches(mpv, "audio", id, expected)
                    {
                        mpv.show_text("Audio track changed", 1600);
                        return;
                    }
                    self.select_audio(mpv, id);
                }
            }
            "neon-track-scope" if self.subs_ready_for_file => {
                if let [_, scope, generation] = args
                    && generation.parse::<u64>() == Ok(self.gen_id)
                {
                    match scope.as_str() {
                        "series" => self.continuity.set_scope(TrackScope::Series),
                        "playlist" => self.continuity.set_scope(TrackScope::Playlist),
                        _ => return,
                    }
                    self.publish_telemetry(mpv);
                }
            }
            "neon-track-defaults" if self.subs_ready_for_file => {
                if let [_, generation] = args
                    && generation.parse::<u64>() == Ok(self.gen_id)
                {
                    self.use_track_defaults(mpv);
                }
            }
            "neon-select-sub" if self.subs_ready_for_file => {
                let slot = match args.get(1).map(String::as_str) {
                    Some("sid") => 0,
                    Some("secondary-sid") => 1,
                    _ => return,
                };
                let Some(id) = args
                    .get(2)
                    .and_then(|s| s.parse::<i64>().ok())
                    .filter(|v| *v >= 0)
                else {
                    return;
                };
                if args.len() > 5
                    || args.get(3).and_then(|s| s.parse::<u64>().ok()) != Some(self.gen_id)
                {
                    return;
                }
                if let Some(expected) = args.get(4)
                    && !subs_ctrl::selection_identity_matches(mpv, "sub", id, expected)
                {
                    mpv.show_text("Subtitle track changed", 1600);
                    return;
                }
                self.select_sub(mpv, slot, id);
            }
            "neon-remove-sub" if self.subs_ready_for_file => {
                if let [_, id, generation, identity] = args
                    && generation.parse::<u64>() == Ok(self.gen_id)
                    && let Ok(id) = id.parse::<i64>()
                    && id > 0
                {
                    self.remove_external_sub(mpv, id, identity);
                }
            }
            "neon-find-cancel" => {
                if let Some(ticket) = args.get(1)
                    && self.finder.cancel_ui(ticket)
                {
                    self.worker.cancel_discovery();
                }
            }
            "neon-find"
                if self.subs_ready_for_file
                    && args.get(1).and_then(|s| s.parse().ok()) == Some(self.gen_id) =>
            {
                if let Err(e) =
                    self.finder
                        .start(mpv, args, &self.worker, self.epochs.next_request())
                {
                    mpv.show_text(e, 1800);
                }
            }
            "neon-toggle-full-dialogue"
                if self.cfg.subtitles.smart_subs && !self.cfg.subtitles.slang.is_empty() =>
            {
                self.finder
                    .cancel_active(mpv, self.gen_id, "Subtitle selection changed");
                self.sub_pins = [false; 2];
                self.retry_selection = None;
                self.continuity.clear_subs();
                self.cfg.subtitles.always_dialogue = !self.cfg.subtitles.always_dialogue;
                self.apply_smart_subtitles(mpv);
                self.publish_telemetry(mpv);
            }
            "neon-sub-mode-cycle" => {
                let mode = match self.sub_mode {
                    SubtitleMode::Primary if self.cfg.subtitles.slang.is_empty() => {
                        SubtitleMode::Off
                    }
                    SubtitleMode::Primary => SubtitleMode::Dual,
                    SubtitleMode::Dual => SubtitleMode::Off,
                    SubtitleMode::Off => SubtitleMode::Primary,
                };
                self.request_sub_mode(mpv, mode, true);
            }
            "neon-set-sub-mode" => {
                if let Some(mode) = match args.get(1).map(String::as_str) {
                    Some("primary") => Some(SubtitleMode::Primary),
                    Some("dual") => Some(SubtitleMode::Dual),
                    Some("off") => Some(SubtitleMode::Off),
                    _ => None,
                } {
                    self.request_sub_mode(mpv, mode, false);
                }
            }
            "neon-set-shader-mode" => {
                if let Some(m) = args.get(1).map(String::as_str)
                    && let Some(mode) = match m {
                        "auto" => Some(ShaderMode::Auto),
                        "purist" => Some(ShaderMode::Purist),
                        "anime" => Some(ShaderMode::Anime),
                        "cinema" => Some(ShaderMode::Cinema),
                        _ => None,
                    }
                {
                    if self.shader_mode != mode {
                        self.pressure = quality_ctrl::PlaybackPressure::default();
                        self.governor
                            .on_seek(self.elapsed_secs(), mpv.frame_drops());
                        self.shader_mode = mode;
                    }
                    self.apply_quality_plan(mpv);
                    mpv.show_text(&format!("Shader Mode: {m}"), 1200);
                    self.publish_telemetry(mpv);
                }
            }
            "neon-set-acoustics" => {
                if let Some(mode) = match args.get(1).map(String::as_str) {
                    Some("reference") => Some(AcousticsMode::Reference),
                    Some("night") => Some(AcousticsMode::Night),
                    Some("headphones") => Some(AcousticsMode::Headphones),
                    _ => None,
                } {
                    let path = self.acoustic_path(AudioPath::detect(mpv));
                    self.acoustics.request(mpv, mode, path, Instant::now());
                    let evidence = self.acoustics.evidence(mpv);
                    let message = match evidence.status {
                        "initialized" => format!("{} · Filter initialized", acoustics::label(mode)),
                        "reference" => "Reference · No Neon filter".into(),
                        "suspended" => "Audio profile suspended · Passthrough".into(),
                        "custom" => "Audio profile controlled by custom filters".into(),
                        "failed" | "restore_incomplete" => self
                            .acoustics
                            .error()
                            .unwrap_or("Audio profile unavailable")
                            .into(),
                        "configured" => "Audio profile configured · Awaiting verification".into(),
                        "waiting" => "Audio profile selected · Waiting for PCM".into(),
                        _ => "Audio profile unavailable".into(),
                    };
                    mpv.show_text(&message, 1600);
                    self.publish_telemetry(mpv);
                }
            }
            "neon-toggle-smooth-pans" => {
                let requested = !self.smooth_pans;
                self.smooth_audio_blocked = AudioPath::detect(mpv).blocked();
                let suspended =
                    requested && (self.smooth_audio_blocked || self.smooth_power_suspended());
                if !requested {
                    self.smooth_pans = false;
                }
                self.smooth_pans_error =
                    match quality_ctrl::configure_smooth_pans(mpv, requested && !suspended) {
                        Ok(()) => {
                            self.smooth_pans = requested;
                            mpv.show_text(
                                if suspended && self.smooth_audio_blocked {
                                    "Smooth pans · suspended for passthrough"
                                } else if suspended {
                                    "Smooth pans · suspended on battery"
                                } else if requested {
                                    "Smooth pans configured"
                                } else {
                                    "Smooth pans: Off"
                                },
                                1500,
                            );
                            None
                        }
                        Err(reason) => {
                            mpv.show_text(reason, 1800);
                            Some(reason)
                        }
                    };
                self.publish_telemetry(mpv);
            }
            "neon-anilist-search" => {
                if let [_, generation, title] = args {
                    if generation.parse::<u64>() != Ok(self.gen_id) {
                        mpv.show_text("AniList results changed", 1500);
                    } else if !self.can_lookup_segments(mpv) {
                        mpv.show_text("AniList unavailable for this file", 1500);
                    } else if let Some(title) = anilist::query_title(title) {
                        let request = self.epochs.next_request();
                        if self.anilist.begin(mpv, self.gen_id, request)
                            && !self
                                .worker
                                .send(WorkerTask::LookupAniList { request, title })
                        {
                            self.anilist.finish(
                                mpv,
                                self.gen_id,
                                request,
                                Err(anilist::Failure::new("AniList search busy")),
                            );
                        }
                    } else {
                        mpv.show_text("Enter an anime title", 1500);
                    }
                }
            }
            "neon-anilist-choose" => {
                if let [_, generation, request, id, episode] = args
                    && generation.parse::<u64>() == Ok(self.gen_id)
                    && self.can_lookup_segments(mpv)
                    && let (Ok(request), Ok(id), Ok(episode)) = (
                        request.parse::<u64>(),
                        id.parse::<u32>(),
                        episode.parse::<u32>(),
                    )
                {
                    match self.anilist.choose(self.gen_id, request, id, episode) {
                        Ok(mal_id) => self.lookup_themes(mpv, mal_id, episode),
                        Err(reason) => mpv.show_text(reason, 1800),
                    }
                }
            }
            "neon-lookup-episode" => {
                if let [_, generation, id, episode] = args
                    && generation.parse::<u64>() == Ok(self.gen_id)
                    && let Ok(id @ 1..=99999999) = id.parse::<u64>()
                    && let Ok(episode @ 1..=4999) = episode.parse::<u32>()
                {
                    self.lookup_themes(mpv, id, episode);
                }
            }
            "neon-lookup-skipdb" => {
                let title = match args {
                    [_, generation, id] if generation.parse::<u64>() == Ok(self.gen_id) => {
                        neon_core::skip::skipdb::Title::new(id, None)
                    }
                    [_, generation, id, season, episode]
                        if generation.parse::<u64>() == Ok(self.gen_id) =>
                    {
                        match (season.parse::<u32>(), episode.parse::<u32>()) {
                            (Ok(season), Ok(episode)) => {
                                neon_core::skip::skipdb::Title::new(id, Some((season, episode)))
                            }
                            _ => None,
                        }
                    }
                    _ => None,
                };
                if let Some(title) = title {
                    self.lookup_skipdb(mpv, title);
                } else {
                    mpv.show_text("Invalid or expired SkipDB lookup", 1500);
                }
            }
            "neon-skip-accept" if self.cfg.skip.enabled && self.file_loaded_at.is_some() => {
                self.refresh_skip_intervals(mpv);
                match args {
                    [_] => self.skip.accept(mpv),
                    [_, generation, revision, token] => {
                        match (generation.parse::<u64>(), revision.parse::<u64>()) {
                            (Ok(generation), Ok(revision)) if generation == self.gen_id => {
                                self.skip.accept_expected(mpv, revision, token);
                            }
                            _ => mpv.show_text("Skip segments changed", 1500),
                        }
                    }
                    _ => mpv.show_text("Skip segments changed", 1500),
                }
            }
            "neon-skip-undo" => self.skip.undo(mpv),
            "neon-segment-jump" => {
                if let [_, generation, revision, index, edge] = args
                    && generation.parse::<u64>() == Ok(self.gen_id)
                    && self.cfg.skip.enabled
                    && self.file_loaded_at.is_some()
                    && let (Ok(revision), Ok(index)) =
                        (revision.parse::<u64>(), index.parse::<usize>())
                {
                    self.refresh_skip_intervals(mpv);
                    if let Err(reason) = self.skip.jump_catalog(mpv, revision, index, edge) {
                        mpv.show_text(reason, 1500);
                    }
                } else {
                    mpv.show_text("Skip segments changed", 1500);
                }
            }
            "neon-ab-bypass" => match args.get(1).map(String::as_str) {
                Some("on") if self.comparison.is_none() => {
                    if self.file_loaded_at.is_none() {
                        return;
                    }
                    match picture_compare::Comparison::begin(mpv, self.active_plan.as_ref()) {
                        picture_compare::Begin::Active(state) => {
                            self.comparison = Some(state);
                        }
                        picture_compare::Begin::Refused(reason) => mpv.show_text(reason, 1400),
                        picture_compare::Begin::Partial(mut state) => {
                            state.release();
                            self.comparison = Some(state);
                            self.service_comparison(mpv);
                            mpv.show_text(
                                "Comparison unavailable: picture change not applied",
                                1500,
                            );
                        }
                    }
                    self.publish_telemetry(mpv);
                }
                Some("off") => {
                    if let Some(state) = self.comparison.as_mut() {
                        state.release();
                        self.service_comparison(mpv);
                    }
                }
                _ => {}
            },
            "neon-hud-toggle" => {
                self.hud_visible = !self.hud_visible;
                self.publish_telemetry(mpv);
            }
            "neon-export-ab-clip" => {
                if self.clip_export.is_some() {
                    mpv.show_text("Clip export already running", 1500);
                    return;
                }
                if args
                    .get(1)
                    .is_some_and(|generation| generation.parse::<u64>() != Ok(self.gen_id))
                {
                    return;
                }
                let a = mpv.get_property_f64("ab-loop-a");
                let b = mpv.get_property_f64("ab-loop-b");
                let path = mpv.get_property_string("path").unwrap_or_default();
                match (a, b) {
                    (Some(start), Some(end))
                        if self.file_loaded_at.is_some()
                            && start.is_finite()
                            && end.is_finite()
                            && start >= 0.
                            && end > start
                            && end - start >= 0.001
                            && !path.is_empty()
                            && !mpv
                                .get_property_f64("duration")
                                .is_some_and(|d| d.is_finite() && d > 0. && end > d + 0.1) =>
                    {
                        if history::local_path(&path).is_none()
                            || mpv.get_property_flag("seekable") != Some(true)
                        {
                            mpv.show_text("Clip export requires a seekable local file", 1800);
                            return;
                        }
                        if let Some(out_dir) = default_clips_dir() {
                            let request = self.epochs.next_request();
                            if self.worker.send(WorkerTask::ExportAbClip {
                                request,
                                media_path: path,
                                start_secs: start,
                                end_secs: end,
                                out_dir,
                                mpv_dir: current_mpv_dir(),
                            }) {
                                self.clip_export = Some((request, Instant::now()));
                                mpv.show_text(
                                    "Exporting lossless clip: keyframe-aligned cut",
                                    1800,
                                );
                            } else {
                                mpv.show_text("Clip export unavailable: worker busy", 2200);
                            }
                            self.publish_telemetry(mpv);
                        } else {
                            mpv.show_text("Cannot export clip: no home directory", 2200);
                        }
                    }
                    _ => mpv.show_text("Set valid A-B loop points first", 1800),
                }
            }
            "neon-sub-search-cancel" => {
                if let [_, generation, slot, track, ticket] = args
                    && generation.parse::<u64>() == Ok(self.gen_id)
                    && slot == self.search.slot()
                    && track.parse::<i64>() == Ok(self.search.track_id())
                    && let Ok(ticket) = ticket.parse::<u64>()
                    && self.search.cancel_request(ticket)
                {
                    self.worker.cancel_subtitle_search();
                }
            }
            "neon-sub-search" => {
                if self.file_loaded_at.is_none() || !self.subs_ready_for_file {
                    return;
                }
                let query = args.get(1).cloned().unwrap_or_default();
                if query.len() > 512 || query.chars().any(char::is_control) {
                    return;
                }
                let slot = if args.get(2).is_some_and(|s| s == "secondary-sid") {
                    "secondary-sid"
                } else {
                    "sid"
                };
                let ticket = if args.len() > 3 {
                    if args.get(3).and_then(|s| s.parse::<u64>().ok()) != Some(self.gen_id)
                        || args.get(4).and_then(|s| s.parse::<i64>().ok())
                            != Some(mpv.get_property_i64(slot).unwrap_or(-1))
                    {
                        return;
                    }
                    let Some(ticket) = args.get(5).and_then(|s| s.parse::<u64>().ok()) else {
                        return;
                    };
                    ticket
                } else {
                    0
                };
                self.handle_sub_search(mpv, query, slot, ticket);
            }
            _ => {}
        }
    }

    fn invalidate_changed_search(&mut self, mpv: &MpvHandle) {
        if let Some((query, ticket)) = self.search.last_request() {
            publish(
                mpv,
                "user-data/neon/search_results",
                &SearchTelemetry {
                    generation: self.gen_id,
                    request: ticket,
                    track_id: self.search.track_id(),
                    slot: self.search.slot(),
                    query: query.to_owned(),
                    status: "Subtitle file changed · Search again".into(),
                    results: Vec::new(),
                },
            );
        }
        self.search.invalidate();
        self.worker.cancel_subtitle_search();
    }

    fn handle_sub_search(
        &mut self,
        mpv: &MpvHandle,
        query: String,
        slot: &'static str,
        ticket: u64,
    ) {
        let sid = mpv.get_property_i64(slot).unwrap_or(-1);
        let identity = search_state::SourceIdentity::capture(mpv, sid);
        self.search.select_source(slot, sid, identity.clone());
        self.search.remember_request(&query, ticket);
        if let Some(cues) = self.search.cached_cues() {
            let results = search_cues(cues, &query, 12);
            publish(
                mpv,
                "user-data/neon/search_results",
                &SearchTelemetry {
                    generation: self.gen_id,
                    request: ticket,
                    track_id: self.search.track_id(),
                    slot: self.search.slot(),
                    query,
                    status: "ready".to_string(),
                    results,
                },
            );
            return;
        }

        if !self
            .search
            .begin_query(query.clone(), ticket, Instant::now())
        {
            return;
        }
        let Some(search_state::SourceIdentity {
            external_path,
            stream_index,
            is_bitmap,
            digest,
        }) = identity
        else {
            self.search.take_pending_request();
            publish(
                mpv,
                "user-data/neon/search_results",
                &SearchTelemetry {
                    generation: self.gen_id,
                    request: ticket,
                    track_id: self.search.track_id(),
                    slot: self.search.slot(),
                    query,
                    status: "No active subtitle track".to_string(),
                    results: Vec::new(),
                },
            );
            return;
        };
        if let Some(lines) = &self.played
            && !is_bitmap
            && external_path.as_ref().is_none_or(|p| p.contains("://"))
        {
            self.search.take_pending_request();
            let cues = lines[usize::from(slot == "secondary-sid")].cues(sid);
            let results = search_cues(cues, &query, 12);
            publish(
                mpv,
                "user-data/neon/search_results",
                &SearchTelemetry {
                    generation: self.gen_id,
                    request: ticket,
                    track_id: self.search.track_id(),
                    slot,
                    query,
                    status: "played".into(),
                    results,
                },
            );
            return;
        }
        let media_path = mpv.get_property_string("path").unwrap_or_default();
        publish(
            mpv,
            "user-data/neon/search_results",
            &SearchTelemetry {
                generation: self.gen_id,
                request: ticket,
                track_id: self.search.track_id(),
                slot: self.search.slot(),
                query,
                status: "loading".to_string(),
                results: Vec::new(),
            },
        );
        self.epochs.next_request();
        let queued = self.worker.send(WorkerTask::ExtractSubtitles {
            gen_id: self.search.generation(),
            media_path,
            external_path,
            external_digest: digest,
            stream_index,
            is_bitmap,
            mpv_dir: current_mpv_dir(),
        });
        if !queued {
            let (query, ticket) = self.search.take_pending_request();
            publish(
                mpv,
                "user-data/neon/search_results",
                &SearchTelemetry {
                    generation: self.gen_id,
                    request: ticket,
                    track_id: self.search.track_id(),
                    slot: self.search.slot(),
                    query,
                    status: "Subtitle search unavailable: worker busy, try again".to_string(),
                    results: Vec::new(),
                },
            );
            self.publish_telemetry(mpv);
        }
    }

    fn drain_worker_results(&mut self, mpv: &MpvHandle) {
        while let Some(res) = self.worker.try_recv() {
            self.commit_worker_result(mpv, res);
        }
    }

    fn commit_worker_result(&mut self, mpv: &MpvHandle, res: WorkerResult) {
        if !matches!(&res, WorkerResult::ClipExported { .. }) && !self.media_current(mpv) {
            if self.file_loaded_at.is_some() {
                self.reject_unverified_worker_result(mpv, &res);
            }
            return;
        }
        match res {
            WorkerResult::Discovered { request, result } => {
                match self.finder.finish(mpv, self.gen_id, request, result) {
                    Ok(Some((slot, id))) => {
                        self.apply_sub_selection(mpv, slot, id);
                        self.finder.refresh_completed_selection(mpv);
                    }
                    Err(e) => {
                        mpv.show_text(e, 1800);
                    }
                    _ => {}
                }
            }
            WorkerResult::HttpTitle { gen_id, title } if gen_id == self.gen_id => {
                let _ = mpv.set_property_string("force-media-title", &title);
                self.history.retitle(&title);
            }
            WorkerResult::AniList { request, result } => {
                self.anilist.finish(mpv, self.gen_id, request, result);
            }
            WorkerResult::AniSkip { gen_id, result }
                if self.skip_request.as_ref().is_some_and(|request| {
                    request.id == gen_id && request.provider == SkipProvider::AniSkip
                }) =>
            {
                if let Some(request) = self.skip_request.take() {
                    self.finish_aniskip(mpv, &request, result);
                }
            }
            WorkerResult::SkipDb { gen_id, result }
                if self.skip_request.as_ref().is_some_and(|request| {
                    request.id == gen_id && request.provider == SkipProvider::SkipDb
                }) =>
            {
                if let Some(request) = self.skip_request.take() {
                    self.finish_skipdb(mpv, &request, result);
                }
            }
            WorkerResult::SubtitlesReady { gen_id, cues } if gen_id == self.search.generation() => {
                let (q, ticket) = self.search.take_pending_request();
                let track_id = self.search.track_id();
                let slot = self.search.slot();
                let current_id = mpv.get_property_i64(slot);
                if !self.search.matches_identity(
                    current_id,
                    current_id
                        .and_then(|id| search_state::SourceIdentity::capture(mpv, id))
                        .as_ref(),
                ) {
                    self.search.invalidate();
                    self.worker.cancel_subtitle_search();
                    publish(
                        mpv,
                        "user-data/neon/search_results",
                        &SearchTelemetry {
                            generation: self.gen_id,
                            request: ticket,
                            track_id,
                            slot,
                            query: q,
                            status: "Subtitle file changed · Search again".into(),
                            results: Vec::new(),
                        },
                    );
                    return;
                }
                match cues {
                    Ok(parsed) => {
                        let results = search_cues(&parsed, &q, 12);
                        self.search.store_cues(parsed);
                        publish(
                            mpv,
                            "user-data/neon/search_results",
                            &SearchTelemetry {
                                generation: self.gen_id,
                                request: ticket,
                                track_id: self.search.track_id(),
                                slot: self.search.slot(),
                                query: q,
                                status: "ready".to_string(),
                                results,
                            },
                        );
                    }
                    Err(msg) => {
                        publish(
                            mpv,
                            "user-data/neon/search_results",
                            &SearchTelemetry {
                                generation: self.gen_id,
                                request: ticket,
                                track_id: self.search.track_id(),
                                slot: self.search.slot(),
                                query: q,
                                status: msg,
                                results: Vec::new(),
                            },
                        );
                    }
                }
            }
            WorkerResult::ClipExported { request, result } => {
                if self.clip_export.is_some_and(|(id, _)| id == request) {
                    self.clip_export = None;
                }
                match result {
                    Ok(path) => {
                        let name = path.file_name().map_or_else(
                            || path.to_string_lossy().into_owned(),
                            |n| n.to_string_lossy().into_owned(),
                        );
                        mpv.show_text(&format!("Saved keyframe clip: {name}"), 2500);
                    }
                    Err(e) => mpv.show_text(&e, 2500),
                }
                self.publish_telemetry(mpv);
            }
            _ => {}
        }
    }

    fn reject_unverified_worker_result(&mut self, mpv: &MpvHandle, res: &WorkerResult) {
        match res {
            WorkerResult::Discovered { request, .. } => {
                if self.finder.reject_stale_result(mpv, self.gen_id, *request) {
                    self.worker.cancel_discovery();
                    mpv.show_text("Playback changed", 1500);
                }
            }
            WorkerResult::AniList { request, .. } => {
                self.anilist.finish(
                    mpv,
                    self.gen_id,
                    *request,
                    Err(anilist::Failure::new("AniList request failed")),
                );
            }
            WorkerResult::AniSkip { gen_id, .. }
                if self.skip_request.as_ref().is_some_and(|request| {
                    request.id == *gen_id && request.provider == SkipProvider::AniSkip
                }) =>
            {
                self.skip_request = None;
                self.set_aniskip_status(mpv, "Media changed; AniSkip lookup discarded", true);
            }
            WorkerResult::SkipDb { gen_id, .. }
                if self.skip_request.as_ref().is_some_and(|request| {
                    request.id == *gen_id && request.provider == SkipProvider::SkipDb
                }) =>
            {
                self.skip_request = None;
                self.set_skipdb_status(mpv, "Media changed; SkipDB lookup discarded", true);
            }
            WorkerResult::SubtitlesReady { gen_id, .. } if *gen_id == self.search.generation() => {
                let (query, ticket) = self.search.take_pending_request();
                let track_id = self.search.track_id();
                let slot = self.search.slot();
                self.search.invalidate();
                self.worker.cancel_subtitle_search();
                publish(
                    mpv,
                    "user-data/neon/search_results",
                    &SearchTelemetry {
                        generation: self.gen_id,
                        request: ticket,
                        track_id,
                        slot,
                        query,
                        status: "Playback changed · Search again".into(),
                        results: Vec::new(),
                    },
                );
            }
            _ => {}
        }
    }

    fn service_comparison(&mut self, mpv: &MpvHandle) {
        let Some(state) = self.comparison.as_mut() else {
            return;
        };
        if state.held && state.observed(mpv) == Some(false) {
            state.release();
            mpv.show_text("Comparison ended: picture settings changed", 1500);
        }
        let now = Instant::now();
        if !state.due(now) {
            return;
        }
        if self.file_loaded_at.is_some()
            && self.shader_inventory.changed(self.config_dir.as_deref())
        {
            self.apply_quality_plan(mpv);
        }
        let Some(state) = self.comparison.as_mut() else {
            return;
        };
        let changed = state.plan_changed(self.active_plan.as_ref());
        let restored = state.restore(mpv, now, self.active_plan.as_ref());
        let exhausted = state.exhausted();
        let incomplete = state.incomplete();
        if restored || exhausted {
            self.comparison = None;
            self.plan_since = now;
            if restored && !incomplete && changed && self.file_loaded_at.is_some() {
                self.apply_quality_plan(mpv);
            }
            if !restored {
                mpv.show_text(
                    "Comparison restore incomplete: select picture mode again",
                    2300,
                );
            }
        }
        self.publish_telemetry(mpv);
    }

    fn periodic_tick(&mut self, mpv: &MpvHandle) {
        if self
            .settings_child
            .as_mut()
            .is_some_and(|child| child.try_wait().is_ok_and(|status| status.is_some()))
        {
            self.settings_child = None;
        }
        if self
            .clip_export
            .is_some_and(|(_, started)| started.elapsed() >= Duration::from_secs(190))
        {
            self.clip_export = None;
            mpv.show_text(
                "Clip export status unavailable: check Videos/neon-clips",
                2500,
            );
            self.publish_telemetry(mpv);
        }
        if self.media_transitioning(mpv) {
            self.prefs.flush_if_due();
            return;
        }
        self.service_comparison(mpv);
        if self.anilist.timed_out() {
            self.worker.cancel_anilist();
            self.anilist.timeout(mpv);
        }
        if self.finder.expire_visible(mpv, self.gen_id, Instant::now()) {
            self.worker.cancel_discovery();
            mpv.show_text("Discovery timed out: try again", 1800);
        }
        if self
            .skip_request
            .as_ref()
            .is_some_and(|request| request.started.elapsed() >= Duration::from_secs(45))
            && let Some(request) = self.skip_request.take()
        {
            self.worker.cancel_skip_lookup();
            match request.provider {
                SkipProvider::AniSkip => {
                    self.set_aniskip_status(mpv, "AniSkip lookup timed out", true)
                }
                SkipProvider::SkipDb => {
                    self.set_skipdb_status(mpv, "SkipDB lookup timed out", true)
                }
            }
        }
        if let Some((query, ticket)) = self.search.expire_request(Instant::now()) {
            publish(
                mpv,
                "user-data/neon/search_results",
                &SearchTelemetry {
                    generation: self.gen_id,
                    request: ticket,
                    track_id: self.search.track_id(),
                    slot: self.search.slot(),
                    query,
                    status: "Subtitle search timed out, try again".to_string(),
                    results: Vec::new(),
                },
            );
            self.publish_telemetry(mpv);
        }
        let previous_error = self.prefs.error();
        self.prefs.flush_if_due();
        if self.prefs.error() != previous_error {
            if let Some(error) = self.prefs.error() {
                mpv.show_text(error, 2500);
            }
            self.publish_telemetry(mpv);
        }
        self.skip
            .check(mpv, self.cfg.skip.enabled, self.cfg.skip.auto_skip);

        if let Some(t) = self.pending_resize_at
            && t.elapsed() >= Duration::from_millis(250)
        {
            self.pending_resize_at = None;
            self.refresh_quality_inputs(mpv);
        }

        if self.last_gov_sample.elapsed().as_secs_f64() >= 2.0 {
            let delayed = self.last_gov_sample.elapsed().as_secs_f64() > 3.5;
            self.last_gov_sample = Instant::now();
            if self.pending_resize_at.is_none() {
                self.refresh_quality_inputs(mpv);
            }
            self.update_tracked_media(mpv);
            let paused = ["pause", "paused-for-cache", "seeking"]
                .iter()
                .any(|p| mpv.get_property_flag(p) == Some(true));
            let idle = mpv.get_property_flag("idle-active").unwrap_or(true);
            if self.history.has_pending() {
                if self.persist_pending_history(mpv) && idle {
                    self.refresh_history(mpv);
                }
            } else if !idle && !paused {
                match self
                    .history
                    .checkpoint(self.config_dir.as_deref(), Instant::now())
                {
                    Ok(Some(position)) => {
                        self.set_history_error(mpv, None);
                        let _ =
                            mpv.set_property_string("user-data/neon/resume", &position.to_string());
                        let _ = mpv.set_property_string(
                            "user-data/neon/resume-id",
                            self.history.current_record_id().unwrap_or(""),
                        );
                    }
                    Ok(None) => {}
                    Err(error) => self.set_history_error(mpv, Some(error)),
                }
            }
            if self.reconcile_audio_controls(mpv) {
                self.publish_telemetry(mpv);
            }
            let resumed_ac = self.pending_ac.is_some()
                && (idle || mpv.get_property_flag("pause") == Some(true))
                && self.resume_ac(mpv);
            if resumed_ac && !idle {
                self.apply_quality_plan(mpv);
                self.publish_telemetry(mpv);
            }
            let drops = mpv.observed_frame_drops();
            if self.active_cache.active {
                self.rebuffer.adjust(
                    mpv,
                    self.elapsed_secs(),
                    false,
                    self.active_cache.cache_secs,
                );
            }
            let pressure = if idle || self.file_loaded_at.is_none() {
                "Idle"
            } else if quality_ctrl::picture_media(mpv) != state::PictureMedia::Moving {
                self.pressure = quality_ctrl::PlaybackPressure::default();
                ""
            } else if paused {
                self.pressure = quality_ctrl::PlaybackPressure::default();
                "Waiting"
            } else {
                self.pressure.sample(mpv, self.played.is_some(), delayed)
            };
            let changed = pressure != self.pressure_label;
            if changed {
                self.pressure_label = pressure;
                let _ = mpv.set_property_string("user-data/neon/pressure", pressure);
            }
            if self.governor.needs_headroom_sample() {
                let stable = pressure == "Stable"
                    && self.comparison.is_none()
                    && self.quality_recovery_allowed()
                    && quality_ctrl::has_headroom(mpv);
                self.governor.record_headroom(self.elapsed_secs(), stable);
            }
            let frozen = paused
                || self.comparison.is_some()
                || !matches!(pressure, "Stable" | "Rendering")
                || self
                    .active_plan
                    .as_ref()
                    .is_none_or(|p| p.shaders.is_empty());
            let action = if let Some(drops) = drops {
                self.governor
                    .on_sample(self.elapsed_secs(), frozen, idle, drops)
            } else {
                self.governor.on_unobserved_sample();
                GovernorAction::None
            };
            if let GovernorAction::StepDown { .. } = action {
                self.apply_quality_plan(mpv);
                self.publish_telemetry(mpv);
            } else if changed
                || !idle
                    && !paused
                    && self
                        .active_plan
                        .as_ref()
                        .is_some_and(|p| !p.shaders.is_empty())
            {
                self.publish_telemetry(mpv);
            }
        }

        if self.last_power_poll.elapsed().as_secs_f64() >= 10.0 {
            self.last_power_poll = Instant::now();
            self.check_cache_ownership(mpv);
            if self.active_cache.active {
                let ram = match self.cfg.cache.ram_override_mib {
                    0 => self.system_ram_mib,
                    n => n,
                };
                let rate = if ["pause", "paused-for-cache", "seeking"]
                    .iter()
                    .any(|p| mpv.get_property_flag(p) == Some(true))
                {
                    None
                } else {
                    cache_ctrl::media_bytes_per_sec(
                        mpv.get_property_f64("video-bitrate"),
                        mpv.get_property_f64("audio-bitrate"),
                    )
                };
                if let Some(next) = self.cache_readjust.update(
                    &self.active_cache,
                    power::available_mib(),
                    rate,
                    mpv.get_property_f64("speed").unwrap_or(1.),
                    ram,
                ) {
                    self.apply_cache_decision(mpv, next);
                    self.publish_telemetry(mpv);
                }
            }
            self.update_power_source(mpv, power::probe_power_source());
        }
    }

    fn update_power_source(&mut self, mpv: &MpvHandle, src: neon_core::governor::PowerSource) {
        let previous_observation = std::mem::replace(&mut self.observed_power, src);
        let previous_power = self.governor.power_source();
        let playing_tier = self.governor.current_tier();
        match self.governor.on_power_update(src, self.smooth_pans) {
            GovernorAction::BatteryMode {
                disable_interpolation,
                ..
            } => {
                self.pending_ac = None;
                if disable_interpolation && (self.smooth_pans || self.smooth_pans_error.is_some()) {
                    self.smooth_pans_error = quality_ctrl::configure_smooth_pans(mpv, false).err();
                }
                if self.file_loaded_at.is_some() {
                    self.apply_quality_plan(mpv);
                }
                mpv.show_text(self.smooth_pans_error.unwrap_or("Battery power"), 1800);
                self.publish_telemetry(mpv);
            }
            GovernorAction::AcRestored { .. } => {
                self.pending_ac = Some(playing_tier);
                if self.file_loaded_at.is_none() || mpv.get_property_flag("pause") == Some(true) {
                    self.resume_ac(mpv);
                    if self.file_loaded_at.is_some() {
                        self.apply_quality_plan(mpv);
                    }
                }
                self.publish_telemetry(mpv);
            }
            _ if self.governor.power_source() != previous_power || src != previous_observation => {
                self.publish_telemetry(mpv)
            }
            _ => {}
        }
    }

    fn update_tracked_media(&mut self, mpv: &MpvHandle) {
        if !self.history.save
            || self.file_loaded_at.is_none()
            || mpv.get_property_i64("editions").unwrap_or(0) > 1
        {
            return;
        }
        let Some(path) = mpv
            .get_property_string("path")
            .and_then(|p| history::local_path(&p))
        else {
            return;
        };
        let title = mpv
            .get_property_string("media-title")
            .filter(|t| !t.trim().is_empty())
            .or_else(|| clean_local_basename(&path))
            .unwrap_or_else(|| path.clone());
        let (Some(time_pos), Some(duration)) = (
            mpv.get_property_f64("time-pos")
                .filter(|value| value.is_finite() && *value >= 0.0),
            mpv.get_property_f64("duration")
                .filter(|value| value.is_finite() && *value > 0.0),
        ) else {
            return;
        };
        self.history.track(
            TrackedMedia {
                path,
                title,
                time_pos,
                duration,
            },
            self.config_dir.as_deref(),
        );
    }

    fn persist_pending_history(&mut self, mpv: &MpvHandle) -> bool {
        let overflowed = self.history.take_overflow();
        let saved = match self
            .history
            .try_persist_pending(self.config_dir.as_deref(), Instant::now())
        {
            Ok(true) => {
                self.set_history_error(mpv, None);
                true
            }
            Ok(false) => false,
            Err(error) => {
                if self.history_error != Some("History queue full; new position not queued") {
                    self.set_history_error(mpv, Some(error));
                }
                false
            }
        };
        if overflowed {
            self.set_history_error(mpv, Some("History queue full; new position not queued"));
        }
        saved
    }

    fn persist_current_history(&mut self, mpv: &MpvHandle) {
        match self.history.persist(self.config_dir.as_deref()) {
            Ok(true) => self.set_history_error(mpv, None),
            Ok(false) => {}
            Err(error) => self.set_history_error(mpv, Some(error)),
        }
    }

    fn set_history_error(&mut self, mpv: &MpvHandle, error: Option<&'static str>) {
        if error != self.history_error {
            if let Some(error) = error {
                eprintln!("neon: {error}");
                mpv.show_text(error, 2500);
            }
            self.history_error = error;
            self.publish_telemetry(mpv);
        }
    }

    fn observe_history_read(&mut self, mpv: &MpvHandle, error: Option<&'static str>) {
        if error.is_some()
            || matches!(
                self.history_error,
                Some("Cannot read history" | "History contains invalid data")
            )
        {
            self.set_history_error(mpv, error);
        }
    }

    fn refresh_history(&mut self, mpv: &MpvHandle) {
        if !self.history.save || !self.cfg.ui.show_recent {
            publish(
                mpv,
                "user-data/neon/history",
                &Vec::<neon_core::history::HistoryEntry>::new(),
            );
            return;
        }
        match HistoryState::entries(self.config_dir.as_deref()) {
            Ok(entries) => {
                self.observe_history_read(mpv, None);
                publish(mpv, "user-data/neon/history", &entries);
            }
            Err(error) => {
                self.observe_history_read(mpv, Some(error));
                publish(
                    mpv,
                    "user-data/neon/history",
                    &Vec::<neon_core::history::HistoryEntry>::new(),
                );
            }
        }
    }

    fn publish_telemetry(&self, mpv: &MpvHandle) {
        let media = if self.file_loaded_at.is_some() {
            quality_ctrl::picture_media(mpv)
        } else {
            state::PictureMedia::None
        };
        let moving = media == state::PictureMedia::Moving;
        let visual = matches!(
            media,
            state::PictureMedia::Moving | state::PictureMedia::Still | state::PictureMedia::Artwork
        );
        let drops = moving.then(|| mpv.observed_frame_drops()).flatten();
        let hwdec = mpv
            .get_property_string("hwdec-current")
            .filter(|s| !s.is_empty())
            .map_or_else(
                || "unknown".to_string(),
                |s| if s == "no" { "sw".into() } else { s },
            );
        let vw = mpv.get_property_i64("video-params/w").unwrap_or(0);
        let vh = mpv.get_property_i64("video-params/h").unwrap_or(0);
        let source_ready = visual && vw > 0 && vh > 0;
        let [dw, dh] = if source_ready {
            quality_ctrl::image_size(mpv).map(i64::from)
        } else {
            [0, 0]
        };
        let resolution = if moving && source_ready {
            resolution_label(vw, vh, dw, dh)
        } else if source_ready {
            format!("{vw}×{vh}")
        } else {
            "–".into()
        };
        let power_str = power_label(self.observed_power);
        let (content_kind, planned_shaders, effective_bpp) = match &self.active_plan {
            Some(p) => (
                p.content_kind.as_str().to_string(),
                shader_names(&p.shaders),
                p.effective_bpp,
            ),
            None => (ContentKind::Unknown.as_str().to_string(), Vec::new(), None),
        };

        let deband = mpv.get_property_flag("deband");
        let read_slot = |name: &str| match mpv.get_property_string(name).as_deref() {
            Some("no") => Some(None),
            Some(s) => s.parse::<i64>().ok().filter(|id| *id > 0).map(Some),
            None => None,
        };
        let slots = [read_slot("sid"), read_slot("secondary-sid")];
        let observed = slots.map(Option::flatten);
        let visible = [
            mpv.get_property_flag("sub-visibility"),
            mpv.get_property_flag("secondary-sub-visibility"),
        ];
        let desired = self.sub_write.map_or([None, None], |w| w.ids);
        let layout = |ids: [Option<i64>; 2]| match ids {
            [Some(_), Some(_)] => "dual",
            [Some(_), None] => "primary",
            [None, None] => "off",
            _ => "secondary_only",
        };
        let known = slots.iter().all(Option::is_some);
        let status = self.sub_write.map_or("unmanaged", |w| {
            w.observed_status(mpv, observed, visible, known, self.sub_pins)
        });
        let seekable = mpv.get_property_flag("seekable");
        let requested_sub = format!("{:?}", self.sub_mode).to_ascii_lowercase();
        let applied_sub = if !known || visible.contains(&None) {
            "unknown"
        } else {
            layout(std::array::from_fn(|i| {
                observed[i].filter(|_| visible[i] == Some(true))
            }))
        };
        let observed_chain = mpv
            .get_property_json("glsl-shaders")
            .and_then(|v| serde_json::from_value::<Vec<String>>(v).ok());
        let shaders = observed_chain.as_ref().map(|chain| shader_names(chain));
        let bypass_confirmed = self
            .comparison
            .as_ref()
            .is_some_and(|state| state.held && state.observed(mpv) == Some(true));
        let passes = (self.comparison.is_none()
            && !planned_shaders.is_empty()
            && self.plan_since.elapsed() >= Duration::from_millis(500)
            && mpv.get_property_flag("seeking") != Some(true))
        .then(|| mpv.get_property_json("vo-passes"))
        .flatten();
        let evidence = |asset: Option<String>| {
            let (status, reason) = quality_ctrl::filter_evidence(
                self.config_dir.as_deref(),
                asset.as_deref(),
                observed_chain.as_deref(),
                bypass_confirmed,
                self.shader_mode,
            );
            let (status, reason) = if status == "configured"
                && asset
                    .as_deref()
                    .zip(passes.as_ref())
                    .is_some_and(|(name, data)| quality_ctrl::observed_pass(name, data))
            {
                ("observed", "timed_pass")
            } else {
                (status, reason)
            };
            FilterEvidence {
                status: status.into(),
                asset,
                reason: Some(reason.into()),
            }
        };
        let luma_asset = planned_shaders
            .iter()
            .find(|s| s.starts_with("ArtCNN") || s.starts_with("FSRCNNX"))
            .cloned();
        let chroma_asset = planned_shaders.iter().find(|s| s.contains("CfL")).cloned();
        let downscale_asset = planned_shaders
            .iter()
            .find(|s| s.starts_with("SSim"))
            .cloned();
        let luma = evidence(luma_asset);
        let chroma = evidence(chroma_asset);
        let downscale = evidence(downscale_asset);
        let all_observed = !planned_shaders.is_empty()
            && [&luma, &chroma, &downscale]
                .iter()
                .filter(|f| f.asset.is_some())
                .filter(|f| f.status == "observed")
                .count()
                == planned_shaders.len();
        let tier_str = self.governor.current_tier().as_str().to_string();
        let shader_mode_str = format!("{:?}", self.shader_mode).to_ascii_lowercase();
        let audio_evidence = self.acoustics.evidence(mpv);
        let mut telemetry = LiveTelemetry {
            schema: STATE_SCHEMA_VERSION,
            generation: self.epochs.load,
            seek_epoch: self.epochs.seek,
            request_epoch: self.epochs.request,
            revision: 0,
            action_id: self.last_action_id.clone(),
            subtitles: SubtitleProtocolState {
                always_dialogue: self.cfg.subtitles.always_dialogue,
                automation_enabled: self.cfg.subtitles.smart_subs,
                requested: requested_sub.clone(),
                decided: if self.sub_write.is_some() {
                    layout(desired)
                } else {
                    "unmanaged"
                }
                .into(),
                applied: applied_sub.into(),
                desired_ids: desired,
                observed_ids: observed,
                visible: visible.map(|v| v.unwrap_or(false)),
                scope: if self.sub_pins.contains(&true) {
                    "file"
                } else {
                    "session"
                }
                .into(),
                reason: match status {
                    "applied" if self.sub_pins.contains(&true) => "manual",
                    "applied" if desired == [None, None] && self.sub_mode != SubtitleMode::Off => {
                        "no_eligible_track"
                    }
                    "applied" if self.sub_mode == SubtitleMode::Dual && desired[1].is_none() => {
                        "single_track"
                    }
                    "applied" => "matched",
                    "unmanaged" if !self.cfg.subtitles.smart_subs => "automation_disabled",
                    "unmanaged" if self.cfg.subtitles.slang.is_empty() => "mpv_language_selection",
                    other => other,
                }
                .into(),
                status: status.into(),
            },
            picture: PictureProtocolState {
                media,
                requested: shader_mode_str.clone(),
                decided: tier_str.clone(),
                applied: if !visual {
                    "inactive"
                } else if bypass_confirmed {
                    "bypassed"
                } else if self.comparison.as_ref().is_some_and(|state| !state.held) {
                    "bypass_restoring"
                } else if self.comparison.is_some() {
                    "bypass_unconfirmed"
                } else if self.shader_mode == ShaderMode::Purist
                    && observed_chain.as_ref().is_some_and(Vec::is_empty)
                    && mpv.get_property_flag("deband") == Some(false)
                {
                    "purist_configured"
                } else if !self.shader_issues.is_empty() {
                    "unverified"
                } else if self.shader_mode != ShaderMode::Purist
                    && self.active_plan.is_some()
                    && planned_shaders.is_empty()
                    && observed_chain.as_ref().is_some_and(Vec::is_empty)
                {
                    "no_shaders_configured"
                } else if all_observed {
                    "passes_observed"
                } else {
                    "unverified"
                }
                .into(),
                image: [dw, dh],
                luma,
                chroma,
                downscale,
                pressure: if moving { self.pressure_label } else { "" }.into(),
                pending_ac: self.pending_ac.is_some(),
                power: power_str.to_string(),
                workload: if moving { self.workload_evidence } else { None },
                shader_issues: if moving {
                    self.shader_issues.clone()
                } else {
                    Vec::new()
                },
            },
            capabilities: CapabilityFlags {
                seekable,
                dual_subtitles: self.dual_available,
                shaders: visual && shaders.as_ref().is_some_and(|chain| !chain.is_empty()),
                hwdec: visual && !matches!(hwdec.as_str(), "sw" | "unknown"),
            },
            tier: tier_str,
            shader_mode: shader_mode_str,
            content_kind: if moving {
                content_kind
            } else {
                ContentKind::Unknown.as_str().into()
            },
            shaders,
            deband,
            effective_bpp: if moving { effective_bpp } else { None },
            drops,
            power: power_str.to_string(),
            acoustics: format!("{:?}", self.acoustics.requested).to_ascii_lowercase(),
            acoustics_applied: audio_evidence
                .applied
                .map(|mode| format!("{mode:?}").to_ascii_lowercase()),
            acoustics_configured: audio_evidence
                .configured
                .map(|mode| format!("{mode:?}").to_ascii_lowercase()),
            acoustics_status: audio_evidence.status.into(),
            audio_path: audio_evidence.path.label().into(),
            smooth_pans: self.smooth_pans,
            smooth_pans_configured: quality_ctrl::smooth_pans_configured(mpv),
            smooth_pans_error: self.smooth_pans_error.map(str::to_owned),
            smooth_pans_suspended: self.smooth_pans
                && (self.smooth_audio_blocked || self.smooth_power_suspended()),
            smooth_pans_passthrough: self.smooth_pans && self.smooth_audio_blocked,
            sub_mode: requested_sub,
            dual_available: self.dual_available,
            idle_hub: self.cfg.ui.idle_hub,
            hub_history: self.history.save && self.cfg.ui.show_recent,
            accent_color: self.cfg.ui.accent_color.clone(),
            hud_visible: self.hud_visible,
            ab_bypass: bypass_confirmed,
            clip_exporting: self.clip_export.is_some(),
            hwdec,
            resolution,
            cache: self.active_cache.clone(),
            config_error: None,
            history_error: self.history_error.map(str::to_owned),
            track_continuity: self.continuity.status,
            verified_sub_timing: self.verified_sub_timing,
            preferences_error: self.prefs.error().map(str::to_owned),
            aniskip_status: self.aniskip_status.map(str::to_owned),
            skipdb_status: self.skipdb_status.map(str::to_owned),
            property_failures: mpv.property_failures(),
            last_property_failure: mpv.last_property_failure(),
            worker_drops: self.worker.dropped(),
            overridden_properties: mpv.overridden_properties(),
            user_config_overrides: mpv.user_config_overrides(),
            user_config_uncertain: mpv.user_config_uncertain(),
        };
        self.state_publisher
            .borrow_mut()
            .send(&mut telemetry, |json| {
                mpv.set_property_string("user-data/neon/state", json) >= 0
            });
    }
}

fn load_config_dir(
    dir: &Path,
) -> Result<(NeonConfig, neon_core::workload::PowerCalibration), String> {
    let text = state_io::read_text(&dir.join("neon.toml"), 1024 * 1024)
        .map_err(|e| format!("Cannot read neon.toml: {e}"))?;
    NeonConfig::from_install_with_measurements(&text, dir).map_err(|e| e.to_string())
}

#[cfg(any(unix, windows))]
struct PlayerSession(std::fs::File);

#[cfg(any(unix, windows))]
impl Drop for PlayerSession {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[cfg(not(any(unix, windows)))]
struct PlayerSession;

enum StartupError {
    Config(String),
    #[cfg(any(unix, windows))]
    Session(String),
}

impl StartupError {
    fn detail(&self) -> &str {
        match self {
            Self::Config(detail) => detail,
            #[cfg(any(unix, windows))]
            Self::Session(detail) => detail,
        }
    }

    fn notice(&self) -> &'static str {
        match self {
            Self::Config(_) => "Neon disabled. Check neon.toml.",
            #[cfg(any(unix, windows))]
            Self::Session(_) => {
                "Neon could not secure this configuration. Close the manager and reopen mpv."
            }
        }
    }
}

fn startup_config(
    mpv: &MpvHandle,
) -> Result<
    (
        PathBuf,
        NeonConfig,
        neon_core::workload::PowerCalibration,
        Option<PlayerSession>,
    ),
    StartupError,
> {
    let dir = mpv
        .expand_path("~~/")
        .filter(|s| !s.is_empty())
        .or_else(|| {
            mpv.get_property_string("options/config-dir")
                .filter(|s| !s.is_empty())
        })
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| {
            StartupError::Config("Cannot locate the mpv configuration directory".to_owned())
        })?;
    #[cfg(unix)]
    let session = {
        let file = std::fs::File::open(&dir).map_err(|e| {
            StartupError::Session(format!("Cannot open configuration directory: {e}"))
        })?;
        file.try_lock_shared()
            .map_err(|e| StartupError::Session(format!("Cannot take player session lock: {e}")))?;
        Some(PlayerSession(file))
    };
    #[cfg(windows)]
    let session = {
        state_io::open_read(&dir.join("neon.toml"))
            .map_err(|e| StartupError::Config(format!("Cannot read neon.toml: {e}")))?;
        let file = windows_session::open(&dir)
            .map_err(|e| StartupError::Session(format!("Cannot open player session: {e}")))?;
        file.try_lock_shared()
            .map_err(|e| StartupError::Session(format!("Cannot take player session lock: {e}")))?;
        Some(PlayerSession(file))
    };
    #[cfg(not(any(unix, windows)))]
    let session = None;
    let (cfg, measurements) = load_config_dir(&dir).map_err(StartupError::Config)?;
    Ok((dir, cfg, measurements, session))
}

fn current_mpv_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
}

fn default_clips_dir() -> Option<PathBuf> {
    clips_dir_from(first_absolute_home([
        std::env::var_os("HOME"),
        std::env::var_os("USERPROFILE"),
    ]))
}

fn first_absolute_home(candidates: [Option<std::ffi::OsString>; 2]) -> Option<PathBuf> {
    candidates
        .into_iter()
        .flatten()
        .map(PathBuf::from)
        .find(|path| path.is_absolute())
}

fn clips_dir_from(home: Option<PathBuf>) -> Option<PathBuf> {
    let home = home.filter(|h| h.is_absolute())?;
    Some(home.join("Videos").join("neon-clips"))
}

fn run_plugin(handle: *mut c_void) -> i32 {
    // SAFETY: handle is the mpv_handle passed by the host loader to mpv_open_cplugin.
    let Some(mpv) = (unsafe { MpvHandle::from_raw(handle) }) else {
        eprintln!("neon: could not resolve libmpv symbols; plugin disabled");
        return -1;
    };
    let api_version = mpv.client_api_version();
    if !client_api_supported(api_version) {
        let (major, minor) = client_api_version_parts(api_version);
        eprintln!(
            "neon: mpv client API {major}.{minor} is unsupported; Neon requires mpv 0.42+ (client API 2.6+)"
        );
        mpv.show_text("Neon requires mpv 0.42 or newer; plugin disabled", 6000);
        return -1;
    }

    let (config_dir, cfg, measurements, _player_session_guard) = match startup_config(&mpv) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("neon: {}; plugin disabled", error.detail());
            let notice = error.notice();
            publish(
                &mpv,
                "user-data/neon/state",
                &serde_json::json!({
                    "schema": 1,
                    "config_error": notice
                }),
            );
            mpv.show_text(notice, 4000);
            return -1;
        }
    };

    let Some(after_end_hook) = mpv_abi::FileHook::after_end(handle) else {
        eprintln!("neon: could not register mpv after-end hook; plugin disabled");
        publish(
            &mpv,
            "user-data/neon/state",
            &serde_json::json!({"schema": 1, "config_error": "File restoration unavailable"}),
        );
        mpv.show_text("File restoration unavailable; Neon disabled", 6000);
        return -1;
    };

    mpv.observe_property(17, "chapter-list", mpv_abi::MPV_FORMAT_NONE);
    mpv.observe_property(18, "duration", MPV_FORMAT_DOUBLE);
    mpv.observe_property(16, "af", mpv_abi::MPV_FORMAT_NONE);
    mpv.observe_property(14, "speed", MPV_FORMAT_DOUBLE);
    mpv.observe_property(1, "volume", MPV_FORMAT_DOUBLE);
    mpv.observe_property(2, "sid", MPV_FORMAT_INT64);
    mpv.observe_property(3, "aid", MPV_FORMAT_INT64);
    mpv.observe_property(4, "idle-active", MPV_FORMAT_FLAG);
    mpv.observe_property(5, "osd-dimensions", mpv_abi::MPV_FORMAT_NONE);
    for (idx, name) in [
        "secondary-sid",
        "sub-visibility",
        "secondary-sub-visibility",
    ]
    .iter()
    .enumerate()
    {
        mpv.observe_property(8 + idx as u64, name, mpv_abi::MPV_FORMAT_NONE);
    }
    mpv.observe_property(11, "sub-text", mpv_abi::MPV_FORMAT_STRING);
    mpv.observe_property(12, "secondary-sub-text", mpv_abi::MPV_FORMAT_STRING);
    mpv.observe_property(13, "paused-for-cache", MPV_FORMAT_FLAG);
    mpv.observe_property(31, "cache", mpv_abi::MPV_FORMAT_NONE);
    mpv.observe_property(7, "track-list", mpv_abi::MPV_FORMAT_NONE);
    mpv.observe_property(6, "display-fps", mpv_abi::MPV_FORMAT_NONE);

    let mut rt = PluginRuntime::with_config(&mpv, Some(config_dir), cfg, measurements);
    if rt.history.save {
        mpv.observe_property(15, "time-pos", MPV_FORMAT_DOUBLE);
    }
    for (idx, name) in cache_ctrl::CACHE_PROPERTIES.iter().enumerate() {
        mpv.observe_property(19 + idx as u64, name, mpv_abi::MPV_FORMAT_NONE);
    }
    for (idx, name) in [
        "hwdec-current",
        "video-rotate",
        "video-aspect-override",
        "video-zoom",
        "audio-out-params/format",
        "audio-params/format",
        "audio-device",
        "options/audio-spdif",
        "af-metadata/neon",
    ]
    .iter()
    .enumerate()
    {
        mpv.observe_property(
            19 + cache_ctrl::CACHE_PROPERTIES.len() as u64 + idx as u64,
            name,
            mpv_abi::MPV_FORMAT_NONE,
        );
    }
    let mut reader =
        buffer::Reader::install(handle, rt.cfg.cache.enabled, rt.cfg.cache.disk_buffer);

    let mut wait_failed = false;
    let mut start_entry = None;
    let mut drain_remaining = 0;
    'event_loop: loop {
        let timeout = if drain_remaining > 0 {
            0.
        } else if reader.as_ref().is_some_and(buffer::Reader::loading) {
            0.02
        } else {
            0.25
        };
        let ev = match mpv.wait_event(timeout) {
            Ok(ev) => ev,
            Err(()) => {
                eprintln!("neon: mpv_wait_event returned null; plugin exiting with error");
                wait_failed = true;
                break 'event_loop;
            }
        };
        let timed_out = matches!(ev, OwnedMpvEvent::Timeout);
        let stale = rt.media_transitioning(&mpv);
        match ev {
            OwnedMpvEvent::Shutdown => break 'event_loop,
            OwnedMpvEvent::StartFile(entry) => {
                start_entry = entry;
                rt.live_media = None;
            }
            OwnedMpvEvent::FileLoaded => {
                if start_entry
                    .zip(continuity::playing_entry(&mpv))
                    .is_none_or(|(expected, live)| expected == live)
                {
                    rt.on_file_loaded(&mpv, start_entry.take());
                }
            }
            OwnedMpvEvent::LoadHook(id) => {
                if let Some(reader) = reader.as_mut() {
                    reader.begin(&mpv, id);
                }
            }
            OwnedMpvEvent::EndFile => {
                rt.live_media = None;
            }
            OwnedMpvEvent::AfterEndHook(id) => {
                rt.restore_file_properties(&mpv);
                after_end_hook.resume(id);
                if let Some(reader) = reader.as_mut() {
                    reader.end_file(&mpv);
                }
                rt.on_end_file(&mpv);
            }
            OwnedMpvEvent::Seek
            | OwnedMpvEvent::PlaybackRestart
            | OwnedMpvEvent::AudioReconfig
            | OwnedMpvEvent::VideoReconfig
            | OwnedMpvEvent::HistoryPosition(_)
                if stale => {}
            OwnedMpvEvent::PropertyChange(ref name) if stale && name != "volume" => {}
            OwnedMpvEvent::VideoReconfig if rt.file_loaded_at.is_some() => {
                rt.pending_resize_at = Some(Instant::now());
            }
            OwnedMpvEvent::Seek => {
                if rt.file_loaded_at.is_some() {
                    rt.skip.on_seek();
                }
                rt.epochs.next_seek();
                let drops = mpv.frame_drops();
                if rt.file_loaded_at.is_some()
                    && rt.comparison.is_none()
                    && rt.quality_recovery_allowed()
                    && mpv.get_property_flag("pause") == Some(true)
                    && mpv.get_property_flag("paused-for-cache") != Some(true)
                    && rt.governor.on_paused_seek(rt.elapsed_secs())
                {
                    rt.apply_quality_plan(&mpv);
                    rt.publish_telemetry(&mpv);
                }
                rt.governor.on_seek(rt.elapsed_secs(), drops);
                rt.history.mark_seek();
                rt.update_tracked_media(&mpv);
            }
            OwnedMpvEvent::PlaybackRestart => {
                if rt.file_loaded_at.is_some() {
                    rt.skip.on_playback_restart(&mpv);
                }
                rt.update_tracked_media(&mpv);
                if rt.reconcile_audio_controls(&mpv) {
                    rt.publish_telemetry(&mpv);
                }
            }
            OwnedMpvEvent::AudioReconfig => {
                rt.reconcile_audio_controls(&mpv);
                rt.publish_telemetry(&mpv);
            }
            OwnedMpvEvent::HistoryPosition(pos) if rt.file_loaded_at.is_some() => {
                rt.history.position(pos);
            }
            OwnedMpvEvent::HistoryPosition(_) => {}
            OwnedMpvEvent::PropertyChange(name) => match name.as_str() {
                "chapter-list" | "duration" => rt.refresh_skip_intervals(&mpv),
                "speed"
                    if (rt.workload.is_some() || rt.battery_workload.is_some())
                        && rt.file_loaded_at.is_some() =>
                {
                    rt.apply_quality_plan(&mpv);
                    rt.publish_telemetry(&mpv);
                }
                "paused-for-cache"
                    if rt.active_cache.active
                        && rt.played.is_some()
                        && mpv.get_property_flag("paused-for-cache") == Some(true)
                        && mpv.get_property_flag("seeking") != Some(true)
                        && mpv.get_property_flag("pause") != Some(true) =>
                {
                    rt.cache_readjust.note_stall();
                    rt.rebuffer
                        .adjust(&mpv, rt.elapsed_secs(), true, rt.active_cache.cache_secs);
                    rt.pressure = quality_ctrl::PlaybackPressure::default();
                    rt.governor.on_seek(rt.elapsed_secs(), mpv.frame_drops());
                }
                name if name == "cache" || cache_ctrl::CACHE_PROPERTIES.contains(&name) => {
                    rt.check_cache_ownership(&mpv);
                }
                "volume" => {
                    if !rt.volume_initialized {
                        rt.volume_initialized = true;
                    } else if let Some(v) = mpv.get_property_f64("volume") {
                        rt.prefs.set_volume(v);
                    }
                }
                "sub-text" | "secondary-sub-text" if rt.played.is_some() => {
                    let secondary = name == "secondary-sub-text";
                    let (slot, time) = if secondary {
                        ("secondary-sid", "secondary-sub-start")
                    } else {
                        ("sid", "sub-start")
                    };
                    if let (Some(lines), Some(id), Some(start), Some(text)) = (
                        &mut rt.played,
                        mpv.get_property_i64(slot),
                        mpv.get_property_f64(time),
                        mpv.get_property_string(&name),
                    ) {
                        lines[usize::from(secondary)].record(id, start, text);
                    }
                }
                "sid" => rt.on_sid_change(&mpv),
                "secondary-sid" => {
                    if rt.search.slot() == "secondary-sid"
                        && !rt.search.current(mpv.get_property_i64("secondary-sid"))
                    {
                        rt.search.invalidate();
                        rt.worker.cancel_subtitle_search();
                    }
                    rt.on_sub_slot_change(&mpv);
                }
                "sub-visibility" | "secondary-sub-visibility" if rt.subs_ready_for_file => {
                    let slot = usize::from(name == "secondary-sub-visibility");
                    if rt.cfg.subtitles.smart_subs
                        && !mpv.explicit_option(&name)
                        && rt.sub_write.is_some_and(|w| {
                            !w.failed
                                && mpv
                                    .get_property_flag(&name)
                                    .is_some_and(|visible| visible != w.ids[slot].is_some())
                        })
                    {
                        let (audio, inventory) = PluginRuntime::subtitle_snapshot(&mpv);
                        if audio == rt.sub_audio && inventory == rt.sub_inventory {
                            rt.sub_pins[slot] = true;
                            if let Some(write) = rt.sub_write
                                && let Some(saved) =
                                    subs_ctrl::RetrySelection::snapshot(&mpv, write, rt.sub_pins)
                            {
                                rt.retry_selection = Some(saved);
                            }
                        }
                    }
                    rt.publish_telemetry(&mpv)
                }
                "track-list" if rt.subs_ready_for_file && rt.file_loaded_at.is_some() => {
                    rt.finder.catalog(&mpv, rt.gen_id);
                    rt.on_sub_inventory_change(&mpv);
                }
                "aid" => {
                    rt.on_aid_change(&mpv);
                    rt.reconcile_audio_controls(&mpv);
                    rt.publish_telemetry(&mpv);
                }
                "af"
                | "audio-out-params/format"
                | "audio-params/format"
                | "audio-device"
                | "options/audio-spdif"
                | "af-metadata/neon" => {
                    rt.reconcile_audio_controls(&mpv);
                    rt.publish_telemetry(&mpv);
                }
                "idle-active" if mpv.get_property_flag("idle-active").unwrap_or(false) => {
                    rt.refresh_history(&mpv);
                }
                "osd-dimensions"
                | "display-fps"
                | "hwdec-current"
                | "video-rotate"
                | "video-aspect-override"
                | "video-zoom" => {
                    rt.pending_resize_at = Some(Instant::now());
                }
                _ => {}
            },
            OwnedMpvEvent::ClientMessage(args) => {
                rt.dispatch_client_message(&mpv, &args, stale);
            }
            OwnedMpvEvent::Timeout | OwnedMpvEvent::VideoReconfig | OwnedMpvEvent::Other(_) => {}
        }
        if let Some(reader) = reader.as_mut() {
            reader.tick(&mpv);
        }
        if timed_out {
            drain_remaining = 0;
        } else if drain_remaining == 0 {
            drain_remaining = 31;
            continue;
        } else {
            drain_remaining -= 1;
            if drain_remaining > 0 {
                continue;
            }
        }
        rt.drain_worker_results(&mpv);
        rt.periodic_tick(&mpv);
    }

    rt.persist_current_history(&mpv);
    rt.prefs.flush_now();
    rt.worker.begin_shutdown();
    drop(reader);
    drop(rt.worker);
    if wait_failed { -1 } else { 0 }
}

/// Entry point invoked by mpv's cplugin loader.
///
/// # Safety
/// `handle` must be a valid `mpv_handle*` owned by the host mpv process.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mpv_open_cplugin(handle: *mut c_void) -> i32 {
    // Catch unwind so a Rust panic can never unwind across the C ABI into mpv.
    match std::panic::catch_unwind(|| run_plugin(handle)) {
        Ok(rc) => rc,
        Err(_) => {
            eprintln!("neon: plugin panicked and exited with error");
            -1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subtitle_search_cancel_requires_exact_media_slot_track_and_ticket() {
        let mock = mpv_abi::test_support::MockMpv::new(&[]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.gen_id = 17;
        rt.search.select("sid", 4);
        let epoch = rt.search.generation();
        rt.search.remember_request("current", 8);
        assert!(rt.search.begin_query("current".into(), 8, Instant::now()));
        for fields in [
            ["16", "sid", "4", "8"],
            ["17", "secondary-sid", "4", "8"],
            ["17", "sid", "3", "8"],
            ["17", "sid", "4", "7"],
        ] {
            let args = ["neon-sub-search-cancel"]
                .into_iter()
                .chain(fields)
                .map(str::to_owned)
                .collect::<Vec<_>>();
            rt.handle_client_message(mock.handle(), &args);
            assert_eq!(rt.search.generation(), epoch);
            assert_eq!(rt.search.last_request(), Some(("current", 8)));
        }
        let args = ["neon-sub-search-cancel", "17", "sid", "4", "8"].map(str::to_owned);
        rt.handle_client_message(mock.handle(), &args);
        assert_ne!(rt.search.generation(), epoch);
        assert!(rt.search.last_request().is_none());

        rt.search.select("sid", 4);
        let reopened = rt.search.generation();
        rt.search.remember_request("new", 9);
        assert!(rt.search.begin_query("new".into(), 9, Instant::now()));
        rt.handle_client_message(mock.handle(), &args);
        assert_eq!(rt.search.generation(), reopened);
        assert_eq!(rt.search.last_request(), Some(("new", 9)));
    }

    #[test]
    fn queued_worker_completion_cannot_commit_to_new_live_media_before_lifecycle_event() {
        let mut mock = mpv_abi::test_support::MockMpv::new(&[
            ("path", "/episode-a.mkv"),
            ("playlist-playing-pos", "0"),
            ("playlist/0/id", "17"),
            ("edition-list", "[]"),
            ("duration", "90"),
            ("chapter-list", "[]"),
            ("force-media-title", "Current episode"),
        ]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.file_loaded_at = Some(Instant::now());
        rt.live_media = LiveMediaIdentity::capture(mock.handle());
        rt.gen_id = 7;
        rt.skip.refresh_chapters(Some(&[]), 90.);
        rt.skip_request = Some(SkipRequest {
            id: 42,
            provider: SkipProvider::AniSkip,
            duration: 90.,
            started: Instant::now(),
        });
        // mpv properties already describe B; the plugin has not consumed EndFile yet.
        mock.set_prop("path", "/episode-b.mkv");
        mock.set_prop("playlist-playing-pos", "1");
        mock.set_prop("playlist/1/id", "18");
        assert!(rt.media_transitioning(mock.handle()));
        rt.commit_worker_result(
            mock.handle(),
            WorkerResult::HttpTitle {
                gen_id: 7,
                title: "Late episode A".into(),
            },
        );
        assert_eq!(
            mock.prop("force-media-title").as_deref(),
            Some("Current episode")
        );
        rt.commit_worker_result(
            mock.handle(),
            WorkerResult::AniSkip {
                gen_id: 42,
                result: Ok(vec![neon_core::skip::SkipInterval {
                    label: "Skip Opening".into(),
                    start_secs: 5.,
                    end_secs: 25.,
                }]),
            },
        );
        assert!(rt.skip.active_at(10.).is_none());
    }

    #[test]
    fn queued_file_loaded_for_old_entry_does_not_initialize_live_new_entry() {
        let mock = mpv_abi::test_support::MockMpv::new(&[
            ("path", "/episode-b.mkv"),
            ("playlist-playing-pos", "1"),
            ("playlist/1/id", "18"),
        ]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.on_file_loaded(mock.handle(), Some(17));
        assert!(rt.file_loaded_at.is_none());
        assert!(rt.live_media.is_none());
        assert_eq!(rt.epochs.load, 0);
    }

    #[test]
    fn old_file_periodic_tick_and_skip_command_cannot_seek_new_live_entry() {
        let mut mock = mpv_abi::test_support::MockMpv::new(&[
            ("path", "/episode-a.mkv"),
            ("playlist-playing-pos", "0"),
            ("playlist/0/id", "17"),
            ("seekable", "yes"),
            ("seeking", "no"),
            ("paused-for-cache", "no"),
            ("pause", "no"),
            ("time-pos", "5"),
        ]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.cfg.skip.enabled = true;
        rt.cfg.skip.auto_skip = true;
        rt.file_loaded_at = Some(Instant::now());
        rt.live_media = LiveMediaIdentity::capture(mock.handle());
        rt.skip.set_intervals(vec![neon_core::skip::SkipInterval {
            label: "Skip Opening".into(),
            start_secs: 0.,
            end_secs: 20.,
        }]);
        mock.set_prop("path", "/episode-b.mkv");
        mock.set_prop("playlist-playing-pos", "1");
        mock.set_prop("playlist/1/id", "18");
        rt.periodic_tick(mock.handle());
        let stale = rt.media_transitioning(mock.handle());
        rt.dispatch_client_message(mock.handle(), &["neon-skip-accept".into()], stale);
        assert!(matches!(
            rt.skip.poll(5., true),
            skip_state::SkipAction::Seek { .. }
        ));
        rt.clip_export = Some((9, Instant::now()));
        rt.commit_worker_result(
            mock.handle(),
            WorkerResult::ClipExported {
                request: 9,
                result: Ok(PathBuf::from("clip.mkv")),
            },
        );
        assert!(rt.clip_export.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn exited_settings_child_is_reaped_without_reopening_preferences() {
        let mock = mpv_abi::test_support::MockMpv::new(&[]);
        let mut rt = PluginRuntime::new(mock.handle());
        let child = std::process::Command::new("sh")
            .args(["-c", "exit 0"])
            .spawn()
            .unwrap();
        let pid = child.id();
        rt.settings_child = Some(child);
        let deadline = Instant::now() + Duration::from_secs(3);
        while rt.settings_child.is_some() && Instant::now() < deadline {
            rt.periodic_tick(mock.handle());
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            rt.settings_child.is_none(),
            "exited settings process was retained"
        );
        let mut status = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
        // SAFETY: observe only; WNOWAIT avoids reaping even if the old PID were recycled.
        let observed = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                status.as_mut_ptr(),
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        assert_eq!(observed, -1, "settings process remained waitable");
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
    }

    #[test]
    fn exact_reload_preserves_manual_deband_and_next_media_resets_it() {
        let mut mock = mpv_abi::test_support::MockMpv::new(&[
            ("playlist-playing-pos", "0"),
            ("playlist/0/id", "10"),
            ("playlist/0/filename", "Film.mkv"),
            ("path", "Film.mkv"),
            ("filename", "Film.mkv"),
            ("file-size", "5000"),
            ("duration", "1400"),
            ("deband", "no"),
            ("glsl-shaders", ""),
        ]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.cfg.video.deband_mode = neon_core::config::DebandMode::Off;
        rt.on_file_loaded(mock.handle(), None);
        rt.handle_client_message(mock.handle(), &["neon-deband-toggle".into()]);
        assert_eq!(rt.manual_deband, Some(true));
        assert_eq!(mock.prop("deband").as_deref(), Some("yes"));
        rt.restore_file_properties(mock.handle());
        rt.on_end_file(mock.handle());
        mock.set_prop("user-data/neon/reload-entry", "10");
        rt.on_file_loaded(mock.handle(), None);
        assert_eq!(rt.manual_deband, Some(true));
        assert_eq!(mock.prop("deband").as_deref(), Some("yes"));
        rt.restore_file_properties(mock.handle());
        rt.on_end_file(mock.handle());
        mock.set_prop("file-size", "6000");
        mock.set_prop("user-data/neon/reload-entry", "10");
        rt.on_file_loaded(mock.handle(), None);
        assert_eq!(rt.manual_deband, None);
        assert_eq!(mock.prop("deband").as_deref(), Some("no"));
    }

    #[test]
    fn quality_input_changes_replan_geometry_and_keep_external_overrides() {
        let mut mock = mpv_abi::test_support::MockMpv::new(&[
            ("video-params/w", "1280"),
            ("video-params/h", "720"),
            ("video-params/pixelformat", "yuv420p"),
            ("video-params/gamma", "srgb"),
            ("video-params/primaries", "bt.709"),
            ("glsl-shaders", ""),
            ("deband", "no"),
            ("scale", "ewa_lanczossharp"),
            (
                "osd-dimensions",
                r#"{"w":1920,"h":1080,"ml":640,"mr":640,"mt":360,"mb":360}"#,
            ),
            ("hwdec-current", "no"),
            ("display-fps", "60"),
            ("container-fps", "24"),
            ("speed", "1"),
        ]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.file_loaded_at = Some(Instant::now());
        rt.apply_quality_plan(mock.handle());
        assert!(rt.active_plan.as_ref().unwrap().downscaling);
        let writes = mock.write_count();
        rt.refresh_quality_inputs(mock.handle());
        assert_eq!(
            mock.write_count(),
            writes,
            "stable inputs must not rewrite options"
        );
        mock.set_prop("scale", "bilinear");
        mock.set_prop(
            "osd-dimensions",
            r#"{"w":1920,"h":1080,"ml":0,"mr":0,"mt":0,"mb":0}"#,
        );
        rt.refresh_quality_inputs(mock.handle());
        assert!(rt.active_plan.as_ref().unwrap().upscaling);
        assert_eq!(mock.prop("scale").as_deref(), Some("bilinear"));
        let before = rt.plan_since;
        mock.set_prop("hwdec-current", "nvdec");
        rt.refresh_quality_inputs(mock.handle());
        assert!(rt.plan_since > before);
        let before = rt.plan_since;
        mock.set_prop("display-fps", "120");
        rt.refresh_quality_inputs(mock.handle());
        assert!(rt.plan_since > before);
    }

    #[test]
    fn picture_telemetry_distinguishes_unknown_failed_and_empty_readback() {
        let mut mock = mpv_abi::test_support::MockMpv::new(&[
            ("video-params/w", "1920"),
            ("video-params/h", "1080"),
            ("video-params/pixelformat", "yuv444p"),
            ("video-params/gamma", "srgb"),
            ("video-params/primaries", "bt.709"),
            (
                "osd-dimensions",
                r#"{"w":1920,"h":1080,"ml":0,"mr":0,"mt":0,"mb":0}"#,
            ),
        ]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.file_loaded_at = Some(Instant::now());
        rt.cfg.video.deband_mode = neon_core::config::DebandMode::On;
        mock.fail_writes(-4);
        rt.apply_quality_plan(mock.handle());
        mock.fail_writes(0);
        let read = |mock: &mpv_abi::test_support::MockMpv| {
            serde_json::from_str::<serde_json::Value>(&mock.prop("user-data/neon/state").unwrap())
                .unwrap()
        };
        rt.publish_telemetry(mock.handle());
        let state = read(&mock);
        assert!(state["deband"].is_null());
        assert!(state["shaders"].is_null());
        assert_eq!(state["picture"]["applied"], "unverified");
        mock.set_prop("glsl-shaders", "[]");
        mock.set_prop("deband", "no");
        rt.publish_telemetry(mock.handle());
        let state = read(&mock);
        assert_eq!(state["deband"], false);
        assert_eq!(state["shaders"], serde_json::json!([]));
        assert_eq!(state["picture"]["applied"], "no_shaders_configured");
        rt.active_plan.as_mut().unwrap().shaders = vec!["~~/shaders/CfL_Prediction.glsl".into()];
        rt.publish_telemetry(mock.handle());
        let state = read(&mock);
        assert_eq!(state["shaders"], serde_json::json!([]));
        assert_eq!(state["capabilities"]["shaders"], false);
        assert_eq!(state["picture"]["chroma"]["asset"], "CfL_Prediction.glsl");
        assert_eq!(state["picture"]["applied"], "unverified");
        mock.set_prop("glsl-shaders", r#"["~~/shaders/CfL_Prediction.glsl"]"#);
        rt.publish_telemetry(mock.handle());
        let state = read(&mock);
        assert_eq!(state["shaders"], serde_json::json!(["CfL_Prediction.glsl"]));
        assert_eq!(state["capabilities"]["shaders"], true);
        assert_ne!(state["picture"]["applied"], "passes_observed");
    }

    #[test]
    fn failed_subtitle_writes_preserve_independent_observations() {
        let mut mock =
            mpv_abi::test_support::MockMpv::new(&[("sid", "7"), ("secondary-sid", "no")]);
        let mut rt = PluginRuntime::new(mock.handle());
        mock.fail_writes(-4);
        rt.sub_mode = SubtitleMode::Off;
        rt.apply_smart_subtitles(mock.handle());
        mock.fail_writes(0);
        rt.publish_telemetry(mock.handle());
        let read = |mock: &mpv_abi::test_support::MockMpv| {
            serde_json::from_str::<serde_json::Value>(&mock.prop("user-data/neon/state").unwrap())
                .unwrap()
        };
        let failed = read(&mock);
        assert_eq!(failed["subtitles"]["observed_ids"][0], 7);
        assert_eq!(
            failed["subtitles"]["desired_ids"],
            serde_json::json!([null, null])
        );
        assert_eq!(failed["subtitles"]["status"], "partial_failure");
        rt.apply_smart_subtitles(mock.handle());
        rt.publish_telemetry(mock.handle());
        let fresh = read(&mock);
        assert_eq!(fresh["subtitles"]["status"], "applied");
        assert_eq!(
            fresh["subtitles"]["observed_ids"],
            serde_json::json!([null, null])
        );
        assert_eq!(mock.prop("sid").as_deref(), Some("no"));
        assert_eq!(mock.prop("secondary-sid").as_deref(), Some("no"));
        assert_eq!(
            mock.handle().get_property_flag("sub-visibility"),
            Some(false)
        );
        assert_eq!(
            mock.handle().get_property_flag("secondary-sub-visibility"),
            Some(false)
        );
    }

    #[test]
    fn config_typo_surfaces_error_instead_of_silent_defaults() {
        let dir = std::env::temp_dir().join(format!("neon-config-typo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(load_config_dir(&dir).is_err());
        std::fs::write(dir.join("neon.toml"), "[video]\nsmooth_pan = true\n").unwrap();
        assert!(load_config_dir(&dir).unwrap_err().contains("smooth_pan"));
        std::fs::write(dir.join("neon.toml"), "[video]\nsmooth_pans = true\n").unwrap();
        assert!(load_config_dir(&dir).unwrap().0.video.smooth_pans);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clips_dir_never_falls_back_to_cwd() {
        assert_eq!(clips_dir_from(None), None);
        assert_eq!(clips_dir_from(Some(PathBuf::from("."))), None);
        assert_eq!(clips_dir_from(Some(PathBuf::from(""))), None);
        assert_eq!(clips_dir_from(Some(PathBuf::from("relative/home"))), None);
        let absolute = if cfg!(windows) {
            r"D:\Users\user"
        } else {
            "/home/user"
        };
        assert_eq!(
            first_absolute_home([Some("".into()), Some(absolute.into())]),
            Some(PathBuf::from(absolute))
        );
        assert_eq!(first_absolute_home([Some("relative".into()), None]), None);
        let home = std::env::temp_dir();
        assert_eq!(
            clips_dir_from(Some(home.clone())),
            Some(home.join("Videos").join("neon-clips"))
        );
    }

    #[test]
    fn battery_saver_suspends_smooth_pans_toggle_and_remembers_preference() {
        let mock = mpv_abi::test_support::MockMpv::new(&[
            ("interpolation", "no"),
            ("video-sync", "audio"),
            ("tscale", "linear"),
        ]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.cfg.hardware.battery_guard = true;
        rt.smooth_pans = false;
        rt.observed_power = neon_core::governor::PowerSource::Battery;
        rt.governor
            .on_power_update(neon_core::governor::PowerSource::Battery, false);
        rt.handle_client_message(mock.handle(), &["neon-toggle-smooth-pans".into()]);
        assert!(rt.smooth_pans);
        assert!(rt.pending_ac.is_none());
        assert_eq!(mock.prop("interpolation").as_deref(), Some("no"));
        // A paused frame or file load on battery must not restore interpolation.
        rt.pending_ac = Some(rt.governor.current_tier());
        assert!(!rt.resume_ac(mock.handle()));
        assert_eq!(mock.prop("interpolation").as_deref(), Some("no"));
        rt.observed_power = neon_core::governor::PowerSource::Ac;
        rt.governor
            .on_power_update(neon_core::governor::PowerSource::Ac, true);
        assert!(rt.resume_ac(mock.handle()));
        assert!(rt.pending_ac.is_none());
        assert_eq!(mock.prop("interpolation").as_deref(), Some("yes"));
        assert_eq!(mock.prop("video-sync").as_deref(), Some("display-resample"));
        assert_eq!(mock.prop("tscale").as_deref(), Some("oversample"));
    }

    #[test]
    fn turning_smooth_pans_off_restores_previous_tscale_and_sync() {
        let mock = mpv_abi::test_support::MockMpv::new(&[
            ("interpolation", "no"),
            ("video-sync", "audio"),
            ("tscale", "linear"),
        ]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.governor
            .on_power_update(neon_core::governor::PowerSource::Ac, false);
        rt.smooth_pans = false;
        rt.handle_client_message(mock.handle(), &["neon-toggle-smooth-pans".into()]);
        assert_eq!(mock.prop("tscale").as_deref(), Some("oversample"));
        rt.handle_client_message(mock.handle(), &["neon-toggle-smooth-pans".into()]);
        assert!(!rt.smooth_pans);
        assert_eq!(mock.prop("interpolation").as_deref(), Some("no"));
        assert_eq!(mock.prop("video-sync").as_deref(), Some("audio"));
        assert_eq!(mock.prop("tscale").as_deref(), Some("linear"));
    }

    #[test]
    fn battery_suspension_reports_failed_restoration_and_ac_reapplies_preference() {
        let mut mock = mpv_abi::test_support::MockMpv::new(&[
            ("interpolation", "no"),
            ("video-sync", "audio"),
            ("tscale", "linear"),
        ]);
        let mut config = NeonConfig::default();
        config.hardware.battery_guard = true;
        let mut rt = PluginRuntime::with_config(mock.handle(), None, config, Default::default());
        rt.update_power_source(mock.handle(), neon_core::governor::PowerSource::Ac);
        rt.handle_client_message(mock.handle(), &["neon-toggle-smooth-pans".into()]);
        assert!(rt.smooth_pans);
        mock.fail_property("interpolation", -8);
        rt.update_power_source(mock.handle(), neon_core::governor::PowerSource::Battery);
        assert_eq!(
            rt.smooth_pans_error,
            Some("Smooth pans restoration incomplete")
        );
        assert_eq!(mock.prop("interpolation").as_deref(), Some("yes"));
        let telemetry: serde_json::Value =
            serde_json::from_str(&mock.prop("user-data/neon/state").unwrap()).unwrap();
        assert_eq!(
            telemetry["smooth_pans_error"],
            "Smooth pans restoration incomplete"
        );
        assert_eq!(telemetry["smooth_pans_suspended"], true);
        assert_eq!(telemetry["smooth_pans_configured"], false);
        rt.update_power_source(mock.handle(), neon_core::governor::PowerSource::Unknown);
        let telemetry: serde_json::Value =
            serde_json::from_str(&mock.prop("user-data/neon/state").unwrap()).unwrap();
        assert_eq!(telemetry["power"], "UNK");
        mock.fail_writes(0);
        rt.update_power_source(mock.handle(), neon_core::governor::PowerSource::Ac);
        assert_eq!(rt.smooth_pans_error, None);
        assert_eq!(
            quality_ctrl::smooth_pans_configured(mock.handle()),
            Some(true)
        );
        rt.handle_client_message(mock.handle(), &["neon-toggle-smooth-pans".into()]);
        assert_eq!(mock.prop("tscale").as_deref(), Some("linear"));
        assert_eq!(mock.prop("interpolation").as_deref(), Some("no"));
    }

    #[test]
    fn smooth_pans_preserves_manual_scaler_and_retains_failed_restore_for_retry() {
        let mut mock = mpv_abi::test_support::MockMpv::new(&[
            ("interpolation", "no"),
            ("video-sync", "audio"),
            ("tscale", "linear"),
        ]);
        assert!(quality_ctrl::configure_smooth_pans(mock.handle(), true).is_ok());
        mock.ignore_property(Some("tscale"));
        assert_eq!(
            quality_ctrl::configure_smooth_pans(mock.handle(), false),
            Err("Smooth pans restoration incomplete")
        );
        assert_eq!(mock.prop("tscale").as_deref(), Some("oversample"));
        mock.ignore_property(None);
        assert!(quality_ctrl::configure_smooth_pans(mock.handle(), false).is_ok());
        assert_eq!(mock.prop("tscale").as_deref(), Some("linear"));
        assert!(quality_ctrl::configure_smooth_pans(mock.handle(), true).is_ok());
        mock.set_prop("tscale", "catmull_rom");
        assert!(quality_ctrl::configure_smooth_pans(mock.handle(), false).is_ok());
        assert_eq!(mock.prop("tscale").as_deref(), Some("catmull_rom"));
        assert_eq!(
            quality_ctrl::configure_smooth_pans(mock.handle(), true),
            Err("Smooth pans controlled by custom settings")
        );
    }

    #[test]
    fn smooth_pans_failed_apply_restores_prior_picture_settings() {
        let mut mock = mpv_abi::test_support::MockMpv::new(&[
            ("interpolation", "no"),
            ("video-sync", "audio"),
            ("tscale", "linear"),
        ]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.governor
            .on_power_update(neon_core::governor::PowerSource::Ac, false);
        rt.smooth_pans = false;
        mock.fail_property("interpolation", -8);
        rt.handle_client_message(mock.handle(), &["neon-toggle-smooth-pans".into()]);
        assert!(!rt.smooth_pans);
        assert_eq!(mock.prop("video-sync").as_deref(), Some("audio"));
        assert_eq!(mock.prop("tscale").as_deref(), Some("linear"));
        assert_eq!(mock.prop("interpolation").as_deref(), Some("no"));
        mock.fail_writes(0);
        mock.mark_local_option("video-sync");
        // Explicit user options remain authoritative.
        mock.set_prop("video-sync", "display-vdrop");
        rt.handle_client_message(mock.handle(), &["neon-toggle-smooth-pans".into()]);
        assert!(!rt.smooth_pans);
        assert_eq!(mock.prop("video-sync").as_deref(), Some("display-vdrop"));
    }

    #[test]
    fn stale_subtitle_search_reply_after_file_switch_is_ignored() {
        let mock = mpv_abi::test_support::MockMpv::new(&[("sid", "1")]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.search.select("sid", 1);
        let stale_gen = rt.search.generation();
        assert!(rt.search.begin("hero".into(), Instant::now()));
        rt.restore_file_properties(mock.handle());
        rt.on_end_file(mock.handle());
        rt.search.select("sid", 1);
        assert_ne!(rt.search.generation(), stale_gen);
        assert!(rt.search.begin("hero".into(), Instant::now()));
        let active_gen = rt.search.generation();
        assert!(!(rt.search.generation() == stale_gen && rt.search.current(Some(1))));
        assert!(rt.search.generation() == active_gen && rt.search.current(Some(1)));
    }

    #[test]
    fn ab_bypass_preserves_user_shaders_and_resets_on_end_file() {
        let mut mock = mpv_abi::test_support::MockMpv::new(&[
            ("glsl-shaders", "~~/shaders/user.glsl"),
            ("deband", "no"),
        ]);
        mock.mark_local_option("glsl-shaders");
        let mut rt = PluginRuntime::new(mock.handle());
        rt.file_loaded_at = Some(Instant::now());
        rt.handle_client_message(mock.handle(), &["neon-ab-bypass".into(), "on".into()]);
        assert!(rt.comparison.is_none());
        assert_eq!(
            mock.prop("glsl-shaders").as_deref(),
            Some("~~/shaders/user.glsl")
        );

        let auto_mock =
            mpv_abi::test_support::MockMpv::new(&[("glsl-shaders", ""), ("deband", "no")]);
        auto_mock
            .handle()
            .set_automatic("glsl-shaders", "~~/shaders/CfL_Prediction_Lite.glsl");
        auto_mock.handle().set_automatic("deband", "yes");
        let mut auto_rt = PluginRuntime::new(auto_mock.handle());
        auto_rt.file_loaded_at = Some(Instant::now());
        auto_rt.handle_client_message(auto_mock.handle(), &["neon-ab-bypass".into(), "on".into()]);
        assert!(auto_rt.comparison.is_some());
        assert_eq!(auto_mock.prop("glsl-shaders").as_deref(), Some(""));
        assert_eq!(auto_mock.prop("deband").as_deref(), Some("no"));
        auto_rt.on_end_file(auto_mock.handle());
        assert!(auto_rt.comparison.is_none());
    }

    #[test]
    fn comparison_restores_actual_values_after_rejected_second_write() {
        let mut mock =
            mpv_abi::test_support::MockMpv::new(&[("glsl-shaders", ""), ("deband", "no")]);
        mock.handle()
            .set_automatic("glsl-shaders", "~~/shaders/CfL_Prediction_Lite.glsl");
        mock.handle().set_automatic("deband", "yes");
        let mut rt = PluginRuntime::new(mock.handle());
        rt.file_loaded_at = Some(Instant::now());
        mock.fail_property("deband", -8);
        rt.handle_client_message(mock.handle(), &["neon-ab-bypass".into(), "on".into()]);
        assert!(rt.comparison.is_none());
        assert_eq!(
            mock.prop("glsl-shaders").as_deref(),
            Some("~~/shaders/CfL_Prediction_Lite.glsl")
        );
        assert_eq!(mock.prop("deband").as_deref(), Some("yes"));
        mock.fail_writes(0);
        mock.ignore_property(Some("glsl-shaders"));
        rt.handle_client_message(mock.handle(), &["neon-ab-bypass".into(), "on".into()]);
        assert!(rt.comparison.is_none());
        assert_eq!(mock.prop("deband").as_deref(), Some("yes"));
    }

    #[test]
    fn comparison_release_preserves_external_override_and_restores_other_field() {
        let mut mock =
            mpv_abi::test_support::MockMpv::new(&[("glsl-shaders", ""), ("deband", "no")]);
        mock.handle()
            .set_automatic("glsl-shaders", "~~/shaders/CfL_Prediction_Lite.glsl");
        mock.handle().set_automatic("deband", "yes");
        let mut rt = PluginRuntime::new(mock.handle());
        rt.file_loaded_at = Some(Instant::now());
        rt.handle_client_message(mock.handle(), &["neon-ab-bypass".into(), "on".into()]);
        assert!(rt.comparison.as_ref().is_some_and(|state| state.held));
        mock.set_prop("glsl-shaders", "~~/shaders/manual.glsl");
        rt.service_comparison(mock.handle());
        assert!(rt.comparison.is_none());
        assert_eq!(
            mock.prop("glsl-shaders").as_deref(),
            Some("~~/shaders/manual.glsl")
        );
        assert_eq!(mock.prop("deband").as_deref(), Some("yes"));
    }

    #[test]
    fn comparison_restoration_retries_without_claiming_active_bypass() {
        let mut mock =
            mpv_abi::test_support::MockMpv::new(&[("glsl-shaders", ""), ("deband", "yes")]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.file_loaded_at = Some(Instant::now());
        rt.handle_client_message(mock.handle(), &["neon-ab-bypass".into(), "on".into()]);
        mock.ignore_property(Some("deband"));
        rt.handle_client_message(mock.handle(), &["neon-ab-bypass".into(), "off".into()]);
        assert!(rt.comparison.as_ref().is_some_and(|state| !state.held));
        assert_eq!(mock.prop("deband").as_deref(), Some("no"));
        mock.ignore_property(None);
        rt.handle_client_message(mock.handle(), &["neon-ab-bypass".into(), "off".into()]);
        assert!(rt.comparison.is_none());
        assert_eq!(mock.prop("deband").as_deref(), Some("yes"));
    }

    #[test]
    fn stale_track_choice_is_rejected_at_native_dispatch() {
        let mock = mpv_abi::test_support::MockMpv::new(&[
            ("sid", "1"),
            ("secondary-sid", "no"),
            ("aid", "1"),
            ("sub-visibility", "yes"),
            ("secondary-sub-visibility", "no"),
            (
                "track-list",
                r#"[{"type":"sub","id":1,"lang":"eng"},{"type":"sub","id":2,"lang":"rus","title":"Replacement","external":true,"external-filename":"/tmp/new.srt"},{"type":"audio","id":1,"lang":"eng"},{"type":"audio","id":2,"lang":"rus"}]"#,
            ),
        ]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.file_loaded_at = Some(Instant::now());
        rt.subs_ready_for_file = true;
        let generation = rt.gen_id.to_string();
        let stale = r#"{"type":"sub","id":2,"lang":"eng","title":"Original","external":true,"external-filename":"/tmp/old.srt"}"#;
        let current = r#"{"type":"sub","id":2,"lang":"rus","title":"Replacement","external":true,"external-filename":"/tmp/new.srt"}"#;
        rt.handle_client_message(
            mock.handle(),
            &[
                "neon-select-sub".into(),
                "sid".into(),
                "2".into(),
                (rt.gen_id + 1).to_string(),
                current.into(),
            ],
        );
        assert_eq!(mock.prop("sid").as_deref(), Some("1"));
        rt.handle_client_message(
            mock.handle(),
            &[
                "neon-select-sub".into(),
                "sid".into(),
                "2".into(),
                generation.clone(),
                stale.into(),
            ],
        );
        assert_eq!(mock.prop("sid").as_deref(), Some("1"));
        rt.handle_client_message(
            mock.handle(),
            &[
                "neon-select-audio".into(),
                "2".into(),
                generation.clone(),
                r#"{"type":"audio","id":2,"lang":"eng"}"#.into(),
            ],
        );
        assert_eq!(mock.prop("file-local-options/aid"), None);
        rt.handle_client_message(
            mock.handle(),
            &[
                "neon-select-sub".into(),
                "sid".into(),
                "2".into(),
                generation.clone(),
                current.into(),
            ],
        );
        assert_eq!(mock.prop("sid").as_deref(), Some("2"));
        rt.handle_client_message(
            mock.handle(),
            &[
                "neon-select-audio".into(),
                "2".into(),
                generation,
                r#"{"type":"audio","id":2,"lang":"rus"}"#.into(),
            ],
        );
        assert_eq!(mock.prop("file-local-options/aid").as_deref(), Some("2"));
    }

    #[test]
    fn audio_switch_resolves_only_unlocked_subtitle_slots() {
        let mut mock = mpv_abi::test_support::MockMpv::new(&[
            ("sid", "1"),
            ("secondary-sid", "2"),
            ("sub-visibility", "yes"),
            ("secondary-sub-visibility", "yes"),
        ]);
        mock.set_track_list(&[
            (1, "audio", "eng", "", true, false, false),
            (1, "sub", "eng", "Signs & Songs", true, false, false),
            (2, "sub", "eng", "English Full", false, false, false),
        ]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.file_loaded_at = Some(Instant::now());
        rt.subs_ready_for_file = true;
        rt.sub_mode = SubtitleMode::Dual;
        rt.sub_pins = [true, false];
        rt.sub_write = Some(subs_ctrl::SubtitleWrite {
            ids: [Some(1), Some(2)],
            failed: false,
        });
        rt.on_aid_change(mock.handle());
        assert_eq!(mock.prop("sid").as_deref(), Some("1"));
        assert!(rt.sub_pins[0]);
        assert!(!rt.sub_pins[1]);
    }

    #[test]
    fn late_inventory_notification_cannot_unpin_a_confirmed_new_subtitle() {
        let mut mock = mpv_abi::test_support::MockMpv::new(&[
            ("sid", "1"),
            ("secondary-sid", "no"),
            ("sub-visibility", "yes"),
            ("secondary-sub-visibility", "no"),
        ]);
        mock.set_track_list(&[(1, "sub", "eng", "Full Dialogue", true, false, false)]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.file_loaded_at = Some(Instant::now());
        rt.subs_ready_for_file = true;
        rt.sub_mode = SubtitleMode::Primary;
        (rt.sub_audio, rt.sub_inventory) = PluginRuntime::subtitle_snapshot(mock.handle());
        rt.sub_write = Some(subs_ctrl::SubtitleWrite {
            ids: [Some(1), None],
            failed: false,
        });
        mock.set_track_list(&[
            (1, "sub", "eng", "Full Dialogue", true, false, false),
            (2, "sub", "eng", "English CC", false, false, false),
        ]);
        rt.apply_sub_selection(mock.handle(), 1, 2);
        assert!(rt.sub_pins[1]);
        assert_eq!(mock.prop("secondary-sid").as_deref(), Some("2"));
        rt.on_sub_inventory_change(mock.handle());
        assert!(
            rt.sub_pins[1],
            "late track inventory erased a verified manual selection"
        );
        assert_eq!(mock.prop("secondary-sid").as_deref(), Some("2"));
    }

    #[test]
    fn unavailable_track_observations_cannot_erase_verified_retry_selection() {
        // This mock has no typed native properties. Represent a verified previous
        // snapshot directly and exercise the unavailable-observation branch.
        let mock = mpv_abi::test_support::MockMpv::new(&[]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.file_loaded_at = Some(Instant::now());
        rt.subs_ready_for_file = true;
        rt.retry_selection = Some(subs_ctrl::RetrySelection::verified_fixture());
        rt.sub_pins = [false, false];
        rt.apply_smart_subtitles(mock.handle());
        assert!(rt.retry_selection.is_some());
    }

    #[test]
    fn failed_subtitle_pick_preserves_only_still_verified_external_intent() {
        for changed in [false, true] {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir()
                .join(format!("neon-failed-sub-{}-{nonce}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            let file = dir.join("good.srt");
            std::fs::write(&file, b"original caption").unwrap();
            let mut mock = mpv_abi::test_support::MockMpv::new(&[
                ("sid", "1"),
                ("secondary-sid", "no"),
                ("sub-visibility", "yes"),
                ("secondary-sub-visibility", "no"),
                ("playlist-pos", "0"),
                ("playlist-playing-pos", "0"),
                ("playlist/0/id", "7"),
                ("path", "/movie.mkv"),
                ("file-size", "100000"),
                ("duration", "30"),
            ]);
            let tracks = serde_json::json!([
                {"type":"sub","id":1,"lang":"eng","title":"Dialogue","codec":"subrip"},
                {"type":"sub","id":2,"lang":"eng","title":"Good","codec":"subrip","external":true,"external-filename":file},
                {"type":"sub","id":3,"lang":"eng","title":"Other","codec":"subrip"},
            ]);
            mock.set_prop("track-list", &tracks.to_string());
            let mut rt = PluginRuntime::new(mock.handle());
            rt.file_loaded_at = Some(Instant::now());
            rt.subs_ready_for_file = true;
            rt.apply_sub_selection(mock.handle(), 0, 2);
            assert!(rt.retry_selection.is_some());
            assert_eq!(mock.prop("sid").as_deref(), Some("2"));
            if changed {
                std::fs::write(&file, b"replacement text").unwrap();
            }
            mock.fail_property("sid", -1);
            rt.apply_sub_selection(mock.handle(), 0, 3);
            assert_eq!(mock.prop("sid").as_deref(), Some("2"));
            assert!(rt.sub_write.is_some_and(|w| w.failed));
            assert_eq!(rt.retry_selection.is_some(), !changed);
            if let Some(saved) = rt.retry_selection.take() {
                mock.fail_writes(0);
                mock.set_prop("sid", "1");
                mock.set_prop("user-data/neon/reload-entry", "7");
                let mut pins = [false; 2];
                mock.set_prop("playlist-playing-pos", "1");
                mock.set_prop("playlist/1/id", "8");
                assert_eq!(saved.restore(mock.handle(), &mut pins), None);
                mock.set_prop("playlist-playing-pos", "0");
                std::fs::write(&file, b"replacement text").unwrap();
                assert_eq!(
                    saved.restore(mock.handle(), &mut pins),
                    Some([false, false])
                );
                assert_eq!(mock.prop("sid").as_deref(), Some("1"));
                std::fs::write(&file, b"original caption").unwrap();
                assert_eq!(saved.restore(mock.handle(), &mut pins), Some([true, false]));
                assert_eq!(mock.prop("sid").as_deref(), Some("2"));
            }
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn delayed_setter_echo_does_not_relearn_or_unpin() {
        let mut mock = mpv_abi::test_support::MockMpv::new(&[
            ("sid", "2"),
            ("secondary-sid", "no"),
            ("sub-visibility", "yes"),
            ("secondary-sub-visibility", "no"),
        ]);
        mock.set_track_list(&[
            (1, "audio", "jpn", "", true, false, false),
            (1, "sub", "eng", "Signs & Songs", true, false, false),
            (2, "sub", "eng", "English [CC]", false, false, false),
        ]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.file_loaded_at = Some(Instant::now());
        rt.subs_ready_for_file = true;
        rt.sub_write = Some(subs_ctrl::SubtitleWrite {
            ids: [Some(2), None],
            failed: false,
        });
        rt.on_sid_change(mock.handle());
        assert_eq!(rt.sub_learner.prefs.len(), 0);
        rt.sub_pins = [true, false];
        rt.sub_write = Some(subs_ctrl::SubtitleWrite {
            ids: [Some(1), None],
            failed: false,
        });
        rt.on_sid_change(mock.handle());
        assert_eq!(rt.sub_learner.prefs.len(), 0);
        assert!(rt.sub_pins[0]);
    }

    #[test]
    fn native_sub_choices_track_even_when_automatic_scoring_is_delegated() {
        for (smart, slang) in [
            (false, vec!["en".into()]),
            (true, vec![]),
            (true, vec!["en".into()]),
        ] {
            let mut mock = mpv_abi::test_support::MockMpv::new(&[
                ("sid", "1"),
                ("secondary-sid", "no"),
                ("sub-visibility", "yes"),
                ("secondary-sub-visibility", "no"),
            ]);
            mock.set_track_list(&[
                (1, "audio", "jpn", "", true, false, false),
                (1, "sub", "eng", "Signs & Songs", true, false, false),
                (2, "sub", "eng", "English CC", false, false, false),
            ]);
            let mut rt = PluginRuntime::new(mock.handle());
            rt.cfg.subtitles.smart_subs = smart;
            rt.cfg.subtitles.slang = slang;
            rt.file_loaded_at = Some(Instant::now());
            rt.subs_ready_for_file = true;
            (rt.sub_audio, rt.sub_inventory) = PluginRuntime::subtitle_snapshot(mock.handle());
            rt.sub_observed = [Some(Some(1)), Some(None)];
            mock.set_prop("sid", "2");
            rt.on_sid_change(mock.handle());
            assert_eq!(rt.continuity.status.primary, TrackStatus::Manual);
            assert!(rt.sub_pins[0]);
            let learned = rt.sub_learner.prefs.len();
            assert_eq!(
                learned,
                usize::from(smart && !rt.cfg.subtitles.slang.is_empty())
            );
            rt.on_sid_change(mock.handle());
            assert_eq!(rt.sub_learner.prefs.len(), learned);
            mock.set_prop("sid", "no");
            rt.on_sid_change(mock.handle());
            assert_eq!(rt.sub_observed[0], Some(None));
            assert!(rt.sub_pins[0]);
            assert_eq!(rt.continuity.status.primary, TrackStatus::Manual);
        }
    }

    #[test]
    fn runtime_cache_off_releases_adaptive_limit_and_rebuffer_ownership() {
        let mut mock = mpv_abi::test_support::MockMpv::new(&[
            ("cache", "auto"),
            ("cache-on-disk", "no"),
            ("demuxer-max-bytes", "33554432"),
            ("demuxer-max-back-bytes", "8388608"),
            ("cache-secs", "20"),
            ("cache-pause-wait", "1"),
        ]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.active_cache = cache_ctrl::apply_decision(
            mock.handle(),
            &rt.cfg.cache,
            8192,
            CacheDecision {
                active: true,
                forward_mib: 128,
                back_mib: 32,
                cache_secs: 60,
                bitrate_mbps: 16.0,
            },
        );
        assert!(rt.active_cache.active);
        rt.rebuffer.configure(mock.handle(), true);
        rt.rebuffer.adjust(mock.handle(), 10.0, true, 60);
        assert_eq!(mock.prop("cache-pause-wait").as_deref(), Some("4.0000"));
        mock.set_prop("cache", "no");
        rt.check_cache_ownership(mock.handle());
        assert!(!rt.active_cache.active);
        assert_eq!(mock.prop("cache").as_deref(), Some("no"));
        assert_eq!(mock.prop("demuxer-max-bytes").as_deref(), Some("33554432"));
        assert_eq!(
            mock.prop("demuxer-max-back-bytes").as_deref(),
            Some("8388608")
        );
        assert_eq!(mock.prop("cache-secs").as_deref(), Some("20"));
        assert_eq!(mock.prop("cache-pause-wait").as_deref(), Some("1"));
        mock.set_prop("cache", "yes");
        rt.check_cache_ownership(mock.handle());
        assert!(!rt.active_cache.active);
    }

    #[test]
    fn end_file_restores_user_cache_after_network_stall() {
        let mock = mpv_abi::test_support::MockMpv::new(&[
            ("cache-on-disk", "no"),
            ("demuxer-max-bytes", "33554432"),
            ("demuxer-max-back-bytes", "8388608"),
            ("cache-secs", "20"),
            ("cache-pause-wait", "1"),
        ]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.active_cache = cache_ctrl::apply_decision(
            mock.handle(),
            &rt.cfg.cache,
            8192,
            CacheDecision {
                active: true,
                forward_mib: 128,
                back_mib: 32,
                cache_secs: 60,
                bitrate_mbps: 16.0,
            },
        );
        rt.rebuffer.configure(mock.handle(), true);
        rt.rebuffer.adjust(mock.handle(), 10.0, true, 60);
        rt.restore_file_properties(mock.handle());
        rt.on_end_file(mock.handle());
        assert!(!rt.active_cache.active);
        assert_eq!(mock.prop("demuxer-max-bytes").as_deref(), Some("33554432"));
        assert_eq!(
            mock.prop("demuxer-max-back-bytes").as_deref(),
            Some("8388608")
        );
        assert_eq!(mock.prop("cache-secs").as_deref(), Some("20"));
        assert_eq!(mock.prop("cache-pause-wait").as_deref(), Some("1"));
    }

    fn fixture_shader_inventory(dir: &Path) -> shader_assets::ShaderInventory {
        use sha2::{Digest, Sha256};
        let mut manifest =
            neon_core::manifest::Manifest::from_json_str(include_str!("../../../manifest.json"))
                .unwrap();
        for asset in &mut manifest.assets {
            if let Ok(bytes) = std::fs::read(dir.join(&asset.dest)) {
                asset.sha256 = Sha256::digest(bytes)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
            }
        }
        shader_assets::ShaderInventory::new(neon_core::shader_assets::ShaderPins::from_manifest(
            &manifest,
        ))
    }

    #[test]
    fn wanted_missing_or_modified_shader_is_never_automatically_applied() {
        use neon_core::config::HardwareTier;
        use neon_core::shader_assets::ShaderStatus;
        let mut mock = mpv_abi::test_support::MockMpv::new(&[
            ("glsl-shaders", ""),
            ("video-params/gamma", "srgb"),
            ("video-params/primaries", "bt.709"),
            ("video-params/w", "1280"),
            ("video-params/h", "720"),
            ("video-params/pixelformat", "yuv420p"),
            ("video-out-params/w", "1280"),
            ("video-out-params/h", "720"),
            ("video-out-params/pixelformat", "yuv420p"),
            (
                "osd-dimensions",
                r#"{"w":1920,"h":1080,"ml":0,"mr":0,"mt":0,"mb":0}"#,
            ),
            ("container-fps", "24"),
            ("speed", "1"),
            ("current-vo", "gpu-next"),
            ("gpu-api", "vulkan"),
            ("vulkan-device", ""),
            ("duration", "5400"),
            ("filename", "Film.mkv"),
        ]);
        let dir =
            std::env::temp_dir().join(format!("neon-shader-integrity-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("shaders")).unwrap();
        let chroma = dir.join("shaders/CfL_Prediction.glsl");
        let luma = dir.join("shaders/FSRCNNX_x2_8-0-4-1.glsl");
        std::fs::write(&chroma, b"chroma fixture").unwrap();
        std::fs::write(&luma, b"luma fixture").unwrap();
        let mut rt = PluginRuntime::new(mock.handle());
        rt.config_dir = Some(dir.clone());
        rt.shader_inventory = fixture_shader_inventory(&dir);
        rt.cfg.hardware.tier = TierSetting::High;
        rt.shader_mode = ShaderMode::Cinema;
        rt.governor = Governor::new(HardwareTier::High, true, false);
        rt.file_loaded_at = Some(Instant::now());
        rt.apply_quality_plan(mock.handle());
        assert_eq!(rt.active_plan.as_ref().unwrap().shaders.len(), 2);
        assert!(rt.shader_issues.is_empty());

        rt.handle_client_message(mock.handle(), &["neon-ab-bypass".into(), "on".into()]);
        assert!(rt.comparison.is_some());
        let before = mock.shader_writes().len();
        std::fs::remove_file(&chroma).unwrap();
        rt.handle_client_message(mock.handle(), &["neon-ab-bypass".into(), "off".into()]);
        assert!(rt.comparison.is_none());
        let valid_chain = "~~/shaders/FSRCNNX_x2_8-0-4-1.glsl";
        assert_eq!(mock.prop("glsl-shaders").as_deref(), Some(valid_chain));
        assert_eq!(&mock.shader_writes()[before..], [valid_chain]);

        rt.handle_client_message(mock.handle(), &["neon-ab-bypass".into(), "on".into()]);
        assert!(rt.comparison.is_some());
        let before = mock.shader_writes().len();
        std::fs::write(&luma, b"modified longer fixture").unwrap();
        rt.refresh_quality_inputs(mock.handle());
        rt.handle_client_message(mock.handle(), &["neon-ab-bypass".into(), "off".into()]);
        assert!(rt.comparison.is_none());
        assert_eq!(&mock.shader_writes()[before..], &[] as &[String]);
        assert!(rt.active_plan.as_ref().unwrap().shaders.is_empty());
        assert_eq!(
            rt.shader_issues
                .iter()
                .map(|issue| issue.status)
                .collect::<Vec<_>>(),
            [ShaderStatus::Missing, ShaderStatus::Modified]
        );
        assert_eq!(mock.prop("glsl-shaders").as_deref(), Some(""));
        let json: serde_json::Value =
            serde_json::from_str(&mock.prop("user-data/neon/state").unwrap()).unwrap();
        assert_eq!(json["picture"]["applied"], "unverified");
        assert_eq!(json["picture"]["shader_issues"][1]["status"], "modified");

        std::fs::write(&chroma, b"chroma fixture").unwrap();
        std::fs::write(&luma, b"luma fixture").unwrap();
        rt.refresh_quality_inputs(mock.handle());
        assert_eq!(rt.active_plan.as_ref().unwrap().shaders.len(), 2);
        assert!(rt.shader_issues.is_empty());

        std::fs::remove_file(&chroma).unwrap();
        mock.mark_local_option("glsl-shaders");
        let custom = "~~/shaders/advanced-custom.glsl";
        mock.set_prop("glsl-shaders", custom);
        rt.apply_quality_plan(mock.handle());
        assert_eq!(mock.prop("glsl-shaders").as_deref(), Some(custom));
        assert!(rt.shader_issues.is_empty());
        assert!(rt.shader_inventory.changed(Some(&dir)));
        assert!(
            !rt.shader_inventory.changed(Some(&dir)),
            "unused changed assets invalidate once, not every periodic sample"
        );

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn calibration_bounds_real_shader_work_and_never_claims_unmeasured_plan() {
        use neon_core::config::HardwareTier;
        use neon_core::governor::PowerSource;
        use state::WorkloadSource;
        let mut mock = mpv_abi::test_support::MockMpv::new(&[
            ("glsl-shaders", ""),
            ("video-params/gamma", "srgb"),
            ("video-params/primaries", "bt.709"),
            ("video-params/w", "1280"),
            ("video-params/h", "720"),
            ("video-params/pixelformat", "yuv420p"),
            ("video-out-params/w", "1280"),
            ("video-out-params/h", "720"),
            ("video-out-params/pixelformat", "yuv420p"),
            ("video-out-params/gamma", "bt.1886"),
            ("video-out-params/primaries", "bt.709"),
            (
                "osd-dimensions",
                r#"{"w":1920,"h":1080,"ml":0,"mr":0,"mt":0,"mb":0}"#,
            ),
            ("container-fps", "24"),
            ("speed", "1"),
            ("current-vo", "gpu-next"),
            ("gpu-api", "vulkan"),
            ("vulkan-device", ""),
            ("duration", "5400"),
            ("filename", "Film.mkv"),
        ]);
        let dir = std::env::temp_dir().join(format!(
            "neon-quality-plan-{}-{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        let shaders = dir.join("shaders");
        std::fs::create_dir_all(&shaders).unwrap();
        for shader in [
            "CfL_Prediction.glsl",
            "CfL_Prediction_Lite.glsl",
            "ArtCNN_C4F32.glsl",
            "ArtCNN_C4F16.glsl",
            "FSRCNNX_x2_8-0-4-1.glsl",
            "SSimDownscaler.glsl",
        ] {
            std::fs::write(shaders.join(shader), b"fixture asset").unwrap();
        }
        let profile = neon_core::workload::Workload {
            matrix_version: 0,
            mode: neon_core::workload::WorkloadMode::Standard,
            bit_depth: neon_core::workload::SampleDepth::Eight,
            additional: Vec::new(),
            matrix_issue: None,
            invalid_base: false,
            latest_attempt: None,
            source: [1280, 720],
            cinema: HardwareTier::High,
            fast: HardwareTier::Balanced,
            cinema_tight: false,
            fast_qualified: Some(true),
            width: 1920,
            height: 1080,
            api: "vulkan".into(),
            shaders: String::new(),
            gpu: Some("Fixture GPU".into()),
            driver: Some("fixture-driver".into()),
        };
        let mut rt = PluginRuntime::new(mock.handle());
        rt.config_dir = Some(dir.clone());
        rt.shader_inventory = fixture_shader_inventory(&dir);
        rt.cfg.hardware.tier = TierSetting::Auto;
        rt.cfg.hardware.calibrated_tier = HardwareTier::High;
        rt.governor = Governor::new(HardwareTier::High, true, true);
        rt.governor.on_power_update(PowerSource::Ac, false);
        rt.workload = Some(profile.clone());
        rt.calibration_device = Some(neon_core::workload::CalibrationDevice {
            gpu: "Fixture GPU".into(),
            driver: "fixture-driver".into(),
        });
        rt.battery_workload = Some(profile);
        rt.file_loaded_at = Some(Instant::now());

        rt.apply_quality_plan(mock.handle());
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::MeasuredSubset
        );
        assert!(rt.quality_recovery_allowed());
        assert_eq!(
            rt.active_plan.as_ref().unwrap().shaders,
            ["~~/shaders/CfL_Prediction.glsl"]
        );
        assert_eq!(rt.governor.current_tier(), HardwareTier::High);

        rt.handle_client_message(
            mock.handle(),
            &["neon-set-shader-mode".into(), "cinema".into()],
        );
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::MeasuredSubset
        );
        assert!(rt.quality_recovery_allowed());
        assert_eq!(
            rt.active_plan.as_ref().unwrap().shaders,
            ["~~/shaders/CfL_Prediction.glsl"]
        );

        rt.handle_client_message(
            mock.handle(),
            &["neon-set-shader-mode".into(), "anime".into()],
        );
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::MeasuredSubset
        );
        assert!(rt.quality_recovery_allowed());
        assert_eq!(
            rt.active_plan.as_ref().unwrap().shaders,
            ["~~/shaders/CfL_Prediction.glsl"]
        );

        rt.handle_client_message(
            mock.handle(),
            &["neon-set-shader-mode".into(), "purist".into()],
        );
        assert!(rt.active_plan.as_ref().unwrap().shaders.is_empty());
        assert!(!rt.quality_recovery_allowed());
        assert_eq!(rt.workload_evidence.unwrap().source, WorkloadSource::Manual);

        rt.cfg.hardware.tier = TierSetting::High;
        rt.handle_client_message(
            mock.handle(),
            &["neon-set-shader-mode".into(), "cinema".into()],
        );
        assert_eq!(rt.workload_evidence.unwrap().source, WorkloadSource::Manual);
        assert!(!rt.quality_recovery_allowed());
        assert_eq!(
            rt.active_plan.as_ref().unwrap().shaders,
            [
                "~~/shaders/CfL_Prediction.glsl",
                "~~/shaders/FSRCNNX_x2_8-0-4-1.glsl",
            ]
        );

        rt.cfg.hardware.battery_guard = true;
        rt.governor.on_power_update(PowerSource::Battery, false);
        rt.apply_quality_plan(mock.handle());
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::BatteryGuard
        );
        assert_eq!(rt.governor.current_tier(), HardwareTier::Lite);
        assert!(rt.active_plan.as_ref().unwrap().shaders.is_empty());
        rt.governor.on_power_update(PowerSource::Ac, false);
        rt.cfg.hardware.battery_guard = false;

        rt.cfg.hardware.tier = TierSetting::Auto;
        rt.handle_client_message(
            mock.handle(),
            &["neon-set-shader-mode".into(), "auto".into()],
        );
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::MeasuredSubset
        );

        for (gamma, primaries) in [
            (None, Some("bt.709")),
            (Some("bt.1886"), None),
            (Some("srgb"), Some("bt.709")),
        ] {
            for (key, value) in [
                ("video-out-params/gamma", gamma),
                ("video-out-params/primaries", primaries),
            ] {
                if let Some(value) = value {
                    mock.set_prop(key, value);
                } else {
                    mock.remove_prop(key);
                }
            }
            rt.refresh_quality_inputs(mock.handle());
            assert_eq!(
                rt.workload_evidence.unwrap().source,
                WorkloadSource::Unmatched,
                "post-filter color must match the actual benchmark: {gamma:?}/{primaries:?}"
            );
            assert_eq!(rt.governor.current_tier(), HardwareTier::Lite);
            assert!(rt.active_plan.as_ref().unwrap().shaders.is_empty());
        }
        mock.set_prop("video-out-params/gamma", "bt.1886");
        mock.set_prop("video-out-params/primaries", "bt.709");
        rt.refresh_quality_inputs(mock.handle());
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::MeasuredSubset
        );

        mock.remove_prop("video-params/gamma");
        rt.refresh_quality_inputs(mock.handle());
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::Unmatched,
            "missing source color cannot masquerade as intentional no shader work"
        );
        mock.set_prop("video-params/gamma", "srgb");
        rt.refresh_quality_inputs(mock.handle());
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::MeasuredSubset
        );

        let managed = mock.prop("glsl-shaders").unwrap();
        mock.mark_local_option("glsl-shaders");
        let custom = "~~/shaders/custom.glsl";
        mock.set_prop("glsl-shaders", custom);
        rt.refresh_quality_inputs(mock.handle());
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::CustomFilters
        );
        assert_eq!(rt.workload_evidence.unwrap().limit, None);
        assert_eq!(mock.prop("glsl-shaders").as_deref(), Some(custom));
        mock.set_prop("option-info/glsl-shaders/set-locally", "no");
        mock.set_prop("glsl-shaders", &managed);
        rt.refresh_quality_inputs(mock.handle());
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::MeasuredSubset
        );
        assert_eq!(rt.governor.current_tier(), HardwareTier::High);

        mock.set_prop("vulkan-device", "Other adapter");
        rt.refresh_quality_inputs(mock.handle());
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::Unmatched
        );
        assert_eq!(rt.governor.current_tier(), HardwareTier::Lite);
        mock.set_prop("vulkan-device", "");
        rt.refresh_quality_inputs(mock.handle());
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::MeasuredSubset
        );

        mock.set_prop("video-out-params/pixelformat", "p010");
        rt.refresh_quality_inputs(mock.handle());
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::Unmatched,
            "8-bit calibration does not measure 10-bit renderer input"
        );
        assert_eq!(rt.governor.current_tier(), HardwareTier::Lite);
        assert!(rt.active_plan.as_ref().unwrap().shaders.is_empty());

        mock.set_prop("video-out-params/pixelformat", "nv12");
        rt.refresh_quality_inputs(mock.handle());
        assert_eq!(rt.governor.current_tier(), HardwareTier::High);

        mock.set_prop("video-out-params/w", "0");
        mock.set_prop("video-out-params/h", "0");
        rt.refresh_quality_inputs(mock.handle());
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::Unmatched,
            "coded geometry cannot stand in for renderer geometry"
        );

        mock.set_prop("video-out-params/w", "1280");
        mock.set_prop("video-out-params/h", "720");
        rt.refresh_quality_inputs(mock.handle());
        assert_eq!(
            rt.governor.current_tier(),
            HardwareTier::High,
            "observed geometry promotes when it matches the stored workload"
        );
        let measured_high = rt.workload.take().unwrap();
        let mut measured_lite = measured_high.clone();
        measured_lite.cinema = HardwareTier::Lite;
        measured_lite.fast = HardwareTier::Lite;
        rt.workload = Some(measured_lite);
        rt.cfg.hardware.calibrated_tier = HardwareTier::Lite;
        rt.governor = Governor::new(HardwareTier::Lite, true, true);
        rt.governor.on_power_update(PowerSource::Ac, false);
        rt.apply_quality_plan(mock.handle());
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::Calibrated,
            "a measured Lite cap must not disappear behind no-shader-work status"
        );
        assert_eq!(
            rt.workload_evidence.unwrap().limit,
            Some(HardwareTier::Lite)
        );

        mock.set_prop("video-out-params/pixelformat", "p010");
        rt.refresh_quality_inputs(mock.handle());
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::Unmatched
        );

        mock.set_prop("video-params/gamma", "pq");
        mock.set_prop("video-params/primaries", "bt.2020");
        rt.refresh_quality_inputs(mock.handle());
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::NoShaderWork,
            "HDR safety is independent from Lite calibration"
        );
        assert!(rt.active_plan.as_ref().unwrap().shaders.is_empty());
        rt.workload = None;
        rt.apply_quality_plan(mock.handle());
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::NoShaderWork,
            "a known HDR exclusion is not a hardware estimate without calibration"
        );
        assert!(rt.active_plan.as_ref().unwrap().shaders.is_empty());

        mock.set_prop("video-params/gamma", "srgb");
        mock.set_prop("video-params/primaries", "bt.709");
        mock.set_prop("video-out-params/pixelformat", "nv12");
        rt.workload = Some(measured_high);
        rt.cfg.hardware.calibrated_tier = HardwareTier::High;
        rt.governor = Governor::new(HardwareTier::High, true, true);
        rt.governor.on_power_update(PowerSource::Ac, false);
        rt.apply_quality_plan(mock.handle());

        mock.set_prop("estimated-vf-fps", "59.94");
        rt.refresh_quality_inputs(mock.handle());
        assert_eq!(rt.governor.current_tier(), HardwareTier::Balanced);
        mock.set_prop("estimated-vf-fps", "24");
        rt.refresh_quality_inputs(mock.handle());
        assert_eq!(
            rt.governor.current_tier(),
            HardwareTier::Balanced,
            "low-cadence stretch must not erase an observed peak"
        );
        mock.set_prop("video-out-params/w", "2560");
        mock.set_prop("video-out-params/h", "1440");
        rt.refresh_quality_inputs(mock.handle());
        assert_eq!(
            rt.governor.current_tier(),
            HardwareTier::Lite,
            "unmeasured post-filter input cannot inherit the smaller coded workload"
        );
        mock.set_prop("video-out-params/w", "0");
        mock.set_prop("video-out-params/h", "0");

        mock.set_prop("video-params/w", "1920");
        mock.set_prop("video-params/h", "1080");
        mock.set_prop("container-fps", "60");
        for _ in 0..3 {
            rt.apply_quality_plan(mock.handle());
            assert_eq!(
                rt.workload_evidence.unwrap().source,
                WorkloadSource::Unmatched
            );
            assert_eq!(rt.governor.current_tier(), HardwareTier::Lite);
            assert!(rt.active_plan.as_ref().unwrap().shaders.is_empty());
        }
        mock.set_prop("video-params/pixelformat", "yuv444p");
        mock.set_prop("video-out-params/pixelformat", "yuv444p");
        rt.apply_quality_plan(mock.handle());
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::NoShaderWork
        );
        assert_eq!(rt.workload_evidence.unwrap().limit, None);
        assert!(rt.active_plan.as_ref().unwrap().shaders.is_empty());
        mock.set_prop("video-params/pixelformat", "yuv420p");
        mock.set_prop("video-out-params/pixelformat", "yuv420p");
        mock.set_prop("video-params/w", "3840");
        mock.set_prop("video-params/h", "2160");
        mock.set_prop("container-fps", "24");
        rt.apply_quality_plan(mock.handle());
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::Unmatched
        );
        assert_eq!(rt.governor.current_tier(), HardwareTier::Lite);
        assert!(rt.active_plan.as_ref().unwrap().shaders.is_empty());
        assert!(rt.active_plan.as_ref().unwrap().linear_downscaling);

        let mut target = rt.workload.as_ref().unwrap().clone();
        target.mode = neon_core::workload::WorkloadMode::Downscale4k;
        target.matrix_version = 1;
        target.source = [3840, 2160];
        rt.workload
            .as_mut()
            .unwrap()
            .merge_measurement(target)
            .unwrap();
        mock.set_prop("video-out-params/pixelformat", "yuv420p");
        rt.apply_quality_plan(mock.handle());
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::Unmatched,
            "a supplemental measurement needs observed post-filter geometry"
        );
        mock.set_prop("video-out-params/w", "3840");
        mock.set_prop("video-out-params/h", "2160");
        rt.apply_quality_plan(mock.handle());
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::Calibrated
        );
        assert_eq!(
            rt.governor.current_tier(),
            HardwareTier::Balanced,
            "same-file cadence peak retains the fast measurement limit"
        );
        mock.set_prop("path", "/fixture/Next Film.mkv");
        mock.set_prop("filename", "Next Film.mkv");
        mock.set_prop("container-fps", "24");
        mock.set_prop("estimated-vf-fps", "24");
        rt.on_file_loaded(mock.handle(), None);
        assert_eq!(rt.peak_fps, 24.);
        rt.apply_quality_plan(mock.handle());
        assert_eq!(rt.governor.current_tier(), HardwareTier::High);
        assert_eq!(
            rt.active_plan.as_ref().unwrap().shaders,
            [
                "~~/shaders/CfL_Prediction.glsl",
                "~~/shaders/SSimDownscaler.glsl",
            ]
        );
        assert!(!rt.active_plan.as_ref().unwrap().linear_downscaling);

        mock.set_prop("video-out-params/pixelformat", "yuv420p10");
        rt.apply_quality_plan(mock.handle());
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::Unmatched
        );
        assert_eq!(rt.governor.current_tier(), HardwareTier::Lite);
        assert!(rt.active_plan.as_ref().unwrap().shaders.is_empty());
        rt.workload.as_mut().unwrap().additional.clear();

        mock.set_prop("video-params/w", "1280");
        mock.set_prop("video-params/h", "720");
        mock.set_prop("vulkan-device", "Different GPU");
        for power in [PowerSource::Ac, PowerSource::Battery] {
            rt.governor.on_power_update(power, false);
            rt.apply_quality_plan(mock.handle());
            assert_eq!(
                rt.workload_evidence.unwrap().source,
                WorkloadSource::Unmatched
            );
            assert_eq!(rt.governor.current_tier(), HardwareTier::Lite);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn calibrated_ladder_prefers_complete_chain_and_separates_sdr_depths() {
        use neon_core::config::HardwareTier::{self, *};
        use neon_core::governor::PowerSource;
        use neon_core::workload::{SampleDepth, Workload, WorkloadMode};
        use state::WorkloadSource;
        let mut mock = mpv_abi::test_support::MockMpv::new(&[
            ("glsl-shaders", ""),
            ("video-params/gamma", "bt.1886"),
            ("video-params/primaries", "bt.709"),
            ("video-params/w", "1280"),
            ("video-params/h", "720"),
            ("video-params/pixelformat", "yuv420p"),
            ("video-out-params/w", "1280"),
            ("video-out-params/h", "720"),
            ("video-out-params/pixelformat", "yuv420p"),
            ("video-out-params/gamma", "bt.1886"),
            ("video-out-params/primaries", "bt.709"),
            (
                "osd-dimensions",
                r#"{"w":1920,"h":1080,"ml":0,"mr":0,"mt":0,"mb":0}"#,
            ),
            ("container-fps", "24"),
            ("speed", "1"),
            ("current-vo", "gpu-next"),
            ("gpu-api", "vulkan"),
            ("vulkan-device", ""),
            ("duration", "1440"),
            ("filename", "[SubsPlease] Show.mkv"),
            (
                "track-list",
                r#"[{"type":"audio","id":1,"lang":"jpn"},{"type":"sub","id":2,"codec":"ass"}]"#,
            ),
        ]);
        let dir = std::env::temp_dir().join(format!("neon-ladder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("shaders")).unwrap();
        for shader in [
            "CfL_Prediction.glsl",
            "CfL_Prediction_Lite.glsl",
            "ArtCNN_C4F16.glsl",
            "ArtCNN_C4F32.glsl",
            "FSRCNNX_x2_8-0-4-1.glsl",
            "SSimDownscaler.glsl",
        ] {
            std::fs::write(dir.join("shaders").join(shader), b"fixture").unwrap();
        }
        let record = |mode: WorkloadMode, bit_depth: SampleDepth, cinema: HardwareTier| Workload {
            matrix_version: u8::from(!mode.is_base()),
            mode,
            bit_depth,
            additional: vec![],
            matrix_issue: None,
            invalid_base: false,
            latest_attempt: None,
            source: mode.source(),
            cinema,
            fast: Lite,
            cinema_tight: false,
            fast_qualified: Some(true),
            width: 1920,
            height: 1080,
            api: "vulkan".into(),
            shaders: String::new(),
            gpu: Some("fixture".into()),
            driver: Some("fixture-driver".into()),
        };
        let mut base = record(WorkloadMode::StandardChroma, SampleDepth::Eight, Lite);
        base.merge_measurement(record(
            WorkloadMode::AnimeUpscale720p,
            SampleDepth::Eight,
            Balanced,
        ))
        .unwrap();
        base.merge_measurement(record(
            WorkloadMode::ChromaUpscale720p,
            SampleDepth::Eight,
            High,
        ))
        .unwrap();
        let mut rt = PluginRuntime::new(mock.handle());
        rt.config_dir = Some(dir.clone());
        rt.shader_inventory = fixture_shader_inventory(&dir);
        rt.cfg.hardware.tier = TierSetting::Auto;
        rt.cfg.hardware.calibrated_tier = High;
        rt.governor = Governor::new(High, true, true);
        rt.governor.on_power_update(PowerSource::Ac, false);
        rt.file_loaded_at = Some(Instant::now());
        rt.workload = Some(base);
        rt.calibration_device = Some(neon_core::workload::CalibrationDevice {
            gpu: "fixture".into(),
            driver: "fixture-driver".into(),
        });
        rt.apply_quality_plan(mock.handle());
        assert_eq!(
            rt.governor.current_tier(),
            Balanced,
            "complete measured anime pair must beat High chroma subset"
        );
        assert_eq!(
            rt.active_plan.as_ref().unwrap().shaders,
            [
                "~~/shaders/CfL_Prediction_Lite.glsl",
                "~~/shaders/ArtCNN_C4F16.glsl"
            ]
        );
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::Calibrated
        );

        let device = rt.calibration_device.take();
        rt.apply_quality_plan(mock.handle());
        assert_eq!(
            rt.active_plan.as_ref().unwrap().shaders,
            ["~~/shaders/CfL_Prediction.glsl"]
        );
        rt.calibration_device = Some(neon_core::workload::CalibrationDevice {
            gpu: "fixture".into(),
            driver: "different-driver".into(),
        });
        rt.apply_quality_plan(mock.handle());
        assert_eq!(
            rt.active_plan.as_ref().unwrap().shaders,
            ["~~/shaders/CfL_Prediction.glsl"]
        );
        rt.calibration_device = device;

        rt.workload
            .as_mut()
            .unwrap()
            .additional
            .iter_mut()
            .find(|r| r.mode == WorkloadMode::AnimeUpscale720p)
            .unwrap()
            .cinema = Lite;
        rt.apply_quality_plan(mock.handle());
        assert_eq!(rt.governor.current_tier(), High);
        assert_eq!(
            rt.active_plan.as_ref().unwrap().shaders,
            ["~~/shaders/CfL_Prediction.glsl"]
        );
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::MeasuredSubset
        );

        mock.set_prop("video-out-params/pixelformat", "p010");
        rt.refresh_quality_inputs(mock.handle());
        assert_eq!(rt.governor.current_tier(), Lite);
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::Unmatched
        );
        rt.workload
            .as_mut()
            .unwrap()
            .merge_measurement(record(
                WorkloadMode::AnimeUpscale720p,
                SampleDepth::Ten,
                Balanced,
            ))
            .unwrap();
        rt.apply_quality_plan(mock.handle());
        assert_eq!(rt.governor.current_tier(), Balanced);
        assert_eq!(
            rt.active_plan.as_ref().unwrap().shaders,
            [
                "~~/shaders/CfL_Prediction_Lite.glsl",
                "~~/shaders/ArtCNN_C4F16.glsl"
            ]
        );

        mock.set_prop("filename", "Film.mkv");
        mock.set_prop("duration", "7200");
        mock.set_prop("track-list", r#"[{"type":"audio","id":1,"lang":"eng"}]"#);
        rt.workload
            .as_mut()
            .unwrap()
            .merge_measurement(record(
                WorkloadMode::CinemaUpscale720p,
                SampleDepth::Ten,
                High,
            ))
            .unwrap();
        rt.apply_quality_plan(mock.handle());
        assert_eq!(rt.governor.current_tier(), High);
        assert_eq!(
            rt.active_plan.as_ref().unwrap().shaders,
            [
                "~~/shaders/CfL_Prediction.glsl",
                "~~/shaders/FSRCNNX_x2_8-0-4-1.glsl"
            ]
        );

        rt.handle_client_message(
            mock.handle(),
            &["neon-set-shader-mode".into(), "anime".into()],
        );
        assert_eq!(rt.governor.current_tier(), Balanced);
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::Calibrated
        );
        assert_eq!(
            rt.active_plan.as_ref().unwrap().shaders,
            [
                "~~/shaders/CfL_Prediction_Lite.glsl",
                "~~/shaders/ArtCNN_C4F16.glsl",
            ]
        );
        rt.handle_client_message(
            mock.handle(),
            &["neon-set-shader-mode".into(), "cinema".into()],
        );
        assert_eq!(rt.governor.current_tier(), High);
        assert_eq!(
            rt.active_plan.as_ref().unwrap().shaders,
            [
                "~~/shaders/CfL_Prediction.glsl",
                "~~/shaders/FSRCNNX_x2_8-0-4-1.glsl",
            ]
        );
        rt.handle_client_message(
            mock.handle(),
            &["neon-set-shader-mode".into(), "auto".into()],
        );

        mock.set_prop("filename", "[SubsPlease] Show.mkv");
        mock.set_prop("duration", "1440");
        mock.set_prop(
            "track-list",
            r#"[{"type":"audio","id":1,"lang":"jpn"},{"type":"sub","id":2,"codec":"ass"}]"#,
        );
        mock.set_prop("video-params/w", "716");
        mock.set_prop("video-out-params/w", "716");
        mock.set_prop("video-params/h", "428");
        mock.set_prop("video-out-params/h", "428");
        mock.set_prop("video-out-params/pixelformat", "yuv420p");
        mock.set_prop(
            "osd-dimensions",
            r#"{"w":1920,"h":1080,"ml":57,"mr":57,"mt":0,"mb":0}"#,
        );
        rt.workload
            .as_mut()
            .unwrap()
            .merge_measurement(record(
                WorkloadMode::SdAnimeUpscale,
                SampleDepth::Eight,
                Balanced,
            ))
            .unwrap();
        rt.apply_quality_plan(mock.handle());
        assert_eq!(rt.governor.current_tier(), Balanced);
        assert_eq!(
            rt.active_plan.as_ref().unwrap().shaders,
            [
                "~~/shaders/CfL_Prediction_Lite.glsl",
                "~~/shaders/ArtCNN_C4F16.glsl"
            ]
        );

        mock.set_prop("video-params/w", "1920");
        mock.set_prop("video-out-params/w", "1920");
        mock.set_prop("video-params/h", "1080");
        mock.set_prop("video-out-params/h", "1080");
        mock.set_prop("video-out-params/pixelformat", "p010");
        mock.set_prop(
            "osd-dimensions",
            r#"{"w":1920,"h":1080,"ml":0,"mr":0,"mt":0,"mb":0}"#,
        );
        rt.workload
            .as_mut()
            .unwrap()
            .merge_measurement(record(
                WorkloadMode::Native1080p,
                SampleDepth::Ten,
                Balanced,
            ))
            .unwrap();
        rt.apply_quality_plan(mock.handle());
        assert_eq!(rt.governor.current_tier(), Balanced);
        assert_eq!(
            rt.active_plan.as_ref().unwrap().shaders,
            ["~~/shaders/CfL_Prediction_Lite.glsl"]
        );

        mock.set_prop("video-params/gamma", "pq");
        mock.set_prop("video-params/primaries", "bt.2020");
        rt.refresh_quality_inputs(mock.handle());
        assert!(rt.active_plan.as_ref().unwrap().shaders.is_empty());
        assert_eq!(
            rt.workload_evidence.unwrap().source,
            WorkloadSource::NoShaderWork
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unmatched_calibration_reports_lite_as_safety_cap_until_file_ends() {
        use neon_core::config::HardwareTier;
        let mock = mpv_abi::test_support::MockMpv::new(&[("vid", "1")]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.file_loaded_at = Some(Instant::now());
        rt.workload = Some(neon_core::workload::Workload {
            matrix_version: 0,
            mode: neon_core::workload::WorkloadMode::Standard,
            bit_depth: neon_core::workload::SampleDepth::Eight,
            additional: Vec::new(),
            matrix_issue: None,
            invalid_base: false,
            latest_attempt: None,
            source: [1280, 720],
            cinema: HardwareTier::High,
            fast: HardwareTier::Balanced,
            cinema_tight: false,
            fast_qualified: Some(true),
            width: 1920,
            height: 1080,
            api: "vulkan".into(),
            shaders: String::new(),
            gpu: None,
            driver: None,
        });
        rt.apply_quality_plan(mock.handle());
        rt.publish_telemetry(mock.handle());
        let read = || {
            serde_json::from_str::<serde_json::Value>(&mock.prop("user-data/neon/state").unwrap())
                .unwrap()
        };
        assert_eq!(
            read()["picture"]["workload"],
            serde_json::json!({
                "limit": "lite", "source": "unmatched"
            })
        );
        assert_eq!(rt.governor.current_tier(), HardwareTier::Lite);
        rt.restore_file_properties(mock.handle());
        rt.on_end_file(mock.handle());
        assert!(read()["picture"]["workload"].is_null());
    }

    #[test]
    fn hiding_recent_history_does_not_clear_a_real_read_or_save_error() {
        let mock = mpv_abi::test_support::MockMpv::new(&[]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.history.save = true;
        rt.cfg.ui.show_recent = false;
        rt.set_history_error(mock.handle(), Some("History contains invalid data"));
        rt.refresh_history(mock.handle());
        rt.persist_current_history(mock.handle());
        let telemetry: serde_json::Value =
            serde_json::from_str(&mock.prop("user-data/neon/state").unwrap()).unwrap();
        assert_eq!(telemetry["history_error"], "History contains invalid data");
    }

    #[test]
    fn persistent_metadata_cannot_start_a_lookup_or_supersede_skipdb() {
        let mock = mpv_abi::test_support::MockMpv::new(&[
            ("duration", "1440"),
            ("chapter-list", "[]"),
            ("edition-list", "[]"),
            ("user-data/neon/mal_id", "1"),
            ("user-data/neon/episode", "1"),
        ]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.cfg.skip.aniskip = true;
        rt.allow_online_segments = true;
        rt.file_loaded_at = Some(Instant::now());
        rt.active_plan = Some(QualityPlan {
            content_kind: ContentKind::Anime,
            effective_bpp: None,
            deband: false,
            shaders: Vec::new(),
            scale: "bilinear",
            cscale: "bilinear",
            dscale: "bilinear",
            linear_downscaling: false,
            upscaling: false,
            downscaling: false,
        });
        rt.skip.refresh_chapters(Some(&[]), 1440.);
        rt.skip_request = Some(SkipRequest {
            id: 42,
            provider: SkipProvider::SkipDb,
            duration: 1440.,
            started: Instant::now(),
        });
        rt.refresh_skip_intervals(mock.handle());
        assert_eq!(rt.skip_request.as_ref().map(|r| r.id), Some(42));
        assert_eq!(rt.epochs.request, 0);
        assert!(rt.aniskip_status.is_none());
        rt.skip_request = None;
        rt.refresh_skip_intervals(mock.handle());
        assert!(rt.skip_request.is_none());
        assert_eq!(rt.epochs.request, 0);
        assert_eq!(
            rt.aniskip_status,
            Some("Find title on AniList or enter MAL ID")
        );
    }

    #[test]
    fn failed_aniskip_lookup_preserves_chapters_and_publishes_the_failure() {
        let mock = mpv_abi::test_support::MockMpv::new(&[]);
        let mut rt = PluginRuntime::new(mock.handle());
        let chapter = neon_core::skip::SkipInterval {
            label: "Skip Opening".into(),
            start_secs: 10.,
            end_secs: 90.,
        };
        rt.skip.set_intervals(vec![chapter.clone()]);
        rt.finish_aniskip(
            mock.handle(),
            &SkipRequest {
                id: 1,
                provider: SkipProvider::AniSkip,
                duration: 1440.,
                started: Instant::now(),
            },
            Err("AniSkip unavailable"),
        );
        let telemetry: serde_json::Value =
            serde_json::from_str(&mock.prop("user-data/neon/state").unwrap()).unwrap();
        assert_eq!(telemetry["aniskip_status"], "AniSkip unavailable");
        assert_eq!(rt.skip.active_at(20.), Some(chapter));
        rt.restore_file_properties(mock.handle());
        rt.on_end_file(mock.handle());
        assert!(rt.aniskip_status.is_none());
    }

    #[test]
    fn title_lookup_publishes_consent_guidance_without_requesting_network() {
        let mock = mpv_abi::test_support::MockMpv::new(&[
            ("duration", "1440"),
            ("chapter-list", "[]"),
            ("edition-list", "[]"),
            ("path", "Example.S02E03.mkv"),
        ]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.cfg.skip.aniskip = true;
        rt.allow_online_segments = true;
        rt.file_loaded_at = Some(Instant::now());
        rt.gen_id = 7;
        rt.active_plan = Some(QualityPlan {
            content_kind: ContentKind::Anime,
            effective_bpp: None,
            deband: false,
            shaders: Vec::new(),
            scale: "bilinear",
            cscale: "bilinear",
            dscale: "bilinear",
            linear_downscaling: false,
            upscaling: false,
            downscaling: false,
        });
        rt.refresh_skip_intervals(mock.handle());
        assert_eq!(
            rt.aniskip_status,
            Some("Find title on AniList or enter MAL ID")
        );
        assert!(rt.skip_request.is_none());
        assert_eq!(mock.prop("user-data/neon/lookup").as_deref(), Some("7"));
        assert_eq!(
            mock.prop("user-data/neon/anilist-title-hint").as_deref(),
            Some("Example Season 2")
        );
        assert!(mock.prop("user-data/neon/anilist").is_none());
    }

    #[test]
    fn online_segment_capability_requires_verified_single_edition() {
        let mut mock =
            mpv_abi::test_support::MockMpv::new(&[("duration", "1440"), ("chapter-list", "[]")]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.cfg.skip.enabled = true;
        rt.cfg.skip.aniskip = true;
        rt.allow_online_segments = true;
        rt.file_loaded_at = Some(Instant::now());
        rt.gen_id = 7;
        rt.refresh_skip_intervals(mock.handle());
        assert!(!rt.can_lookup_segments(mock.handle()));
        assert_eq!(mock.prop("user-data/neon/lookup").as_deref(), Some(""));
        mock.set_prop("edition-list", "[{},{}]");
        rt.refresh_skip_intervals(mock.handle());
        assert!(!rt.can_lookup_segments(mock.handle()));
        rt.lookup_themes(mock.handle(), 1, 1);
        rt.lookup_skipdb(
            mock.handle(),
            neon_core::skip::skipdb::Title::new("tt0000001", None).unwrap(),
        );
        assert!(rt.skip_request.is_none());
        assert_eq!(rt.epochs.request, 0);
        mock.set_prop("edition-list", "[]");
        mock.set_prop("editions", "2");
        assert!(!rt.can_lookup_segments(mock.handle()));
        mock.set_prop("editions", "0");
        rt.refresh_skip_intervals(mock.handle());
        assert!(rt.can_lookup_segments(mock.handle()));
        assert_eq!(mock.prop("user-data/neon/lookup").as_deref(), Some("7"));
        assert_eq!(
            mock.prop("user-data/neon/skipdb-lookup").as_deref(),
            Some("7")
        );
    }

    #[test]
    fn explicit_mal_lookup_cannot_bypass_private_or_offline_gate() {
        let mock = mpv_abi::test_support::MockMpv::new(&[("duration", "1440")]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.cfg.skip.enabled = true;
        rt.cfg.skip.aniskip = true;
        rt.allow_online_segments = false;
        rt.file_loaded_at = Some(Instant::now());
        rt.skip.refresh_chapters(Some(&[]), 1440.);
        rt.gen_id = 3;
        rt.handle_client_message(
            mock.handle(),
            &[
                "neon-lookup-episode".into(),
                "3".into(),
                "52991".into(),
                "2".into(),
            ],
        );
        rt.handle_client_message(
            mock.handle(),
            &["neon-anilist-search".into(), "3".into(), "Fixture".into()],
        );
        assert!(mock.prop("user-data/neon/anilist").is_none());
        assert!(rt.skip_request.is_none());
        assert_eq!(rt.epochs.request, 0);
    }

    #[test]
    fn duplicate_manual_aniskip_lookup_does_not_replace_active_request() {
        let mock =
            mpv_abi::test_support::MockMpv::new(&[("duration", "1440"), ("edition-list", "[]")]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.cfg.skip.enabled = true;
        rt.cfg.skip.aniskip = true;
        rt.allow_online_segments = true;
        rt.file_loaded_at = Some(Instant::now());
        rt.skip.refresh_chapters(Some(&[]), 1440.);
        rt.gen_id = 3;
        rt.skip_request = Some(SkipRequest {
            id: 15,
            provider: SkipProvider::AniSkip,
            duration: 1440.,
            started: Instant::now(),
        });
        rt.lookup_themes(mock.handle(), 52991, 2);
        assert_eq!(rt.skip_request.as_ref().map(|r| r.id), Some(15));
        assert_eq!(rt.epochs.request, 0);
    }

    #[test]
    fn manual_episode_lookup_rejects_stale_generation_and_resets_on_end_file() {
        let mock = mpv_abi::test_support::MockMpv::new(&[("duration", "1440")]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.gen_id = 5;
        rt.handle_client_message(
            mock.handle(),
            &[
                "neon-lookup-episode".into(),
                "4".into(),
                "52991".into(),
                "3".into(),
            ],
        );
        assert!(rt.skip_request.is_none());
        rt.skip_request = Some(SkipRequest {
            id: 5,
            provider: SkipProvider::AniSkip,
            duration: 1440.,
            started: Instant::now(),
        });
        rt.restore_file_properties(mock.handle());
        rt.on_end_file(mock.handle());
        assert!(rt.skip_request.is_none());
        assert_ne!(rt.gen_id, 5);
    }

    #[test]
    fn smart_subs_off_skips_writes_and_learning_on_audio_switch() {
        let mut mock = mpv_abi::test_support::MockMpv::new(&[
            ("sid", "2"),
            ("secondary-sid", "no"),
            ("sub-visibility", "yes"),
            ("secondary-sub-visibility", "no"),
        ]);
        mock.set_track_list(&[
            (1, "audio", "eng", "", true, false, false),
            (1, "sub", "eng", "Signs", true, false, false),
            (2, "sub", "eng", "Dialogue", false, false, false),
        ]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.cfg.subtitles.smart_subs = false;
        rt.file_loaded_at = Some(Instant::now());
        rt.subs_ready_for_file = true;
        rt.sub_write = Some(subs_ctrl::SubtitleWrite {
            ids: [Some(2), None],
            failed: false,
        });
        let writes_before = mock.write_count();
        rt.on_aid_change(mock.handle());
        assert_eq!(mock.write_count(), writes_before);
        rt.on_sid_change(mock.handle());
        assert_eq!(mock.prop("sid").as_deref(), Some("2"));
        assert_eq!(mock.prop("secondary-sid").as_deref(), Some("no"));
        assert_eq!(rt.sub_learner.prefs.len(), 0);
    }

    #[test]
    fn smooth_pans_never_resume_during_passthrough_and_restore_for_pcm() {
        use neon_core::governor::PowerSource;
        let mut mock = mpv_abi::test_support::MockMpv::new(&[
            ("af", "[]"),
            ("audio-params/format", "spdif-ac3"),
            ("audio-out-params/format", "spdif-ac3"),
            ("interpolation", "no"),
            ("video-sync", "audio"),
            ("tscale", "linear"),
            ("idle-active", "no"),
        ]);
        let mut cfg = NeonConfig::default();
        cfg.video.smooth_pans = true;
        cfg.hardware.battery_guard = true;
        let mut rt = PluginRuntime::with_config(mock.handle(), None, cfg, Default::default());
        assert_eq!(mock.prop("interpolation").as_deref(), Some("no"));
        rt.governor.on_power_update(PowerSource::Battery, true);
        rt.pending_ac = Some(neon_core::config::HardwareTier::Balanced);
        rt.governor.on_power_update(PowerSource::Ac, true);
        rt.observed_power = PowerSource::Ac;
        assert!(rt.resume_ac(mock.handle()));
        assert_eq!(mock.prop("video-sync").as_deref(), Some("audio"));
        assert_eq!(mock.prop("interpolation").as_deref(), Some("no"));
        mock.set_prop("audio-params/format", "floatp");
        mock.set_prop("audio-out-params/format", "floatp");
        rt.reconcile_audio_controls(mock.handle());
        assert_eq!(mock.prop("interpolation").as_deref(), Some("yes"));
        assert_eq!(mock.prop("video-sync").as_deref(), Some("display-resample"));
        mock.set_prop("audio-out-params/format", "spdif-ac3");
        rt.reconcile_audio_controls(mock.handle());
        assert_eq!(mock.prop("interpolation").as_deref(), Some("no"));
        assert_eq!(mock.prop("video-sync").as_deref(), Some("audio"));
        assert_eq!(mock.prop("tscale").as_deref(), Some("linear"));
    }

    #[test]
    fn speed_controls_preserve_bitstream_and_allow_neutral_reset_and_pcm() {
        let mut mock = mpv_abi::test_support::MockMpv::new(&[
            ("speed", "1"),
            ("audio-params/format", "spdif-ac3"),
            ("audio-out-params/format", "spdif-ac3"),
        ]);
        let mut rt = PluginRuntime::new(mock.handle());
        for args in [
            vec!["neon-speed-toggle".into()],
            vec!["neon-speed-step".into(), "0.1".into()],
            vec!["neon-speed-step".into(), "-0.1".into()],
            vec!["neon-speed-set".into(), "0.25".into()],
        ] {
            rt.handle_client_message(mock.handle(), &args);
            assert_eq!(mock.handle().get_property_f64("speed"), Some(1.0));
        }
        mock.set_prop("speed", "1.25");
        rt.handle_client_message(mock.handle(), &["neon-speed-set".into(), "1".into()]);
        assert_eq!(mock.handle().get_property_f64("speed"), Some(1.0));
        mock.set_prop("audio-params/format", "floatp");
        mock.set_prop("audio-out-params/format", "floatp");
        rt.handle_client_message(mock.handle(), &["neon-speed-step".into(), "0.1".into()]);
        assert_eq!(mock.handle().get_property_f64("speed"), Some(1.1));
        rt.handle_client_message(mock.handle(), &["neon-speed-toggle".into()]);
        assert_eq!(mock.handle().get_property_f64("speed"), Some(1.0));
        rt.handle_client_message(mock.handle(), &["neon-speed-toggle".into()]);
        assert_eq!(mock.handle().get_property_f64("speed"), Some(1.1));
        mock.set_prop("speed", "100");
        rt.handle_client_message(mock.handle(), &["neon-speed-step".into(), "0.1".into()]);
        assert_eq!(mock.handle().get_property_f64("speed"), Some(100.0));
        rt.handle_client_message(mock.handle(), &["neon-speed-set".into(), "NaN".into()]);
        assert_eq!(mock.handle().get_property_f64("speed"), Some(100.0));
    }

    #[test]
    fn headphone_crossfeed_preserves_bitstream_passthrough() {
        let mock = mpv_abi::test_support::MockMpv::new(&[("audio-out-params/format", "spdif-ac3")]);
        let mut rt = PluginRuntime::new(mock.handle());
        rt.handle_client_message(
            mock.handle(),
            &["neon-set-acoustics".into(), "headphones".into()],
        );
        assert_eq!(rt.acoustics.requested, AcousticsMode::Headphones);
        assert_eq!(rt.acoustics.evidence(mock.handle()).status, "suspended");
        assert_eq!(
            mock.prop("audio-out-params/format").as_deref(),
            Some("spdif-ac3")
        );
    }
}
