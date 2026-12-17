mod history;
mod mpv_abi;
mod power;
mod prefs;
mod search_state;
mod skip_state;
mod state;
mod worker;

#[cfg(target_os = "windows")]
pub use crate::mpv_abi::win_symbols::*;

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use neon_core::acoustics;
use neon_core::cache::{self, CacheDecision, CacheInput};
use neon_core::config::{AcousticsMode, NeonConfig, ShaderMode, SubtitleMode};
use neon_core::governor::{Governor, GovernorAction};
use neon_core::quality::{self, ContentKind, MediaSignals, QualityPlan, VideoMetrics};
use neon_core::skip::{Chapter, detect_chapter_skips, parse_anime_episode};
use neon_core::subs::scorer::{
    AudioTrack, SessionSubLearner, SubTrack, classify_audio, is_dual_available, select_subtitles,
};
use neon_core::subs::search::search_cues;
use neon_core::title::clean_local_basename;

use crate::history::{HistoryState, TrackedMedia};
use crate::mpv_abi::{
    MPV_FORMAT_DOUBLE, MPV_FORMAT_FLAG, MPV_FORMAT_INT64, MpvHandle, OwnedMpvEvent,
    client_api_supported, client_api_version_parts,
};
use crate::prefs::PrefsStore;
use crate::search_state::SubSearchState;
use crate::skip_state::SkipState;
use crate::state::{
    LiveTelemetry, SearchTelemetry, SkipTelemetry, power_label, publish, resolution_label,
    shader_names,
};
use crate::worker::{BackgroundWorker, WorkerResult, WorkerTask};

struct InitialCacheProps {
    max_bytes: Option<String>,
    max_back_bytes: Option<String>,
    cache_secs: Option<String>,
    disk: Option<String>,
    directory: Option<String>,
}

struct PluginRuntime {
    config_dir: Option<PathBuf>,
    volume_initialized: bool,
    history: HistoryState,
    cfg: NeonConfig,
    governor: Governor,
    prefs: PrefsStore,
    sub_learner: SessionSubLearner,
    worker: BackgroundWorker,
    started_at: Instant,
    last_gov_sample: Instant,
    last_power_poll: Instant,
    file_loaded_at: Option<Instant>,
    pending_resize_at: Option<Instant>,
    last_osd_dims: (i64, i64),
    cache_readjusted: bool,
    gen_id: u64,
    search: SubSearchState,

    shader_mode: ShaderMode,
    acoustics_mode: AcousticsMode,
    smooth_pans: bool,
    sub_mode: SubtitleMode,
    dual_available: bool,
    subs_ready_for_file: bool,
    manual_deband: Option<bool>,
    hud_visible: bool,
    ab_bypass: bool,

    initial_cache: InitialCacheProps,
    active_plan: Option<QualityPlan>,
    active_cache: CacheDecision,
    skip: SkipState,
    system_ram_mib: u64,
    config_error: Option<String>,
}

impl PluginRuntime {
    fn new(mpv: &MpvHandle) -> Self {
        let config_dir = mpv
            .expand_path("~~/")
            .filter(|s| !s.is_empty())
            .or_else(|| {
                mpv.get_property_string("options/config-dir")
                    .filter(|s| !s.is_empty())
            })
            .map(PathBuf::from);
        let (cfg, config_error) = match config_dir.as_deref() {
            Some(dir) => load_config_dir(dir),
            None => (NeonConfig::default(), None),
        };
        if let Some(err) = &config_error {
            eprintln!("neon: {err}; using default settings");
        }

        let prefs = config_dir
            .as_deref()
            .map_or_else(PrefsStore::in_memory, PrefsStore::load);
        if let Some(vol) = prefs.volume()
            && mpv
                .get_property_f64("volume")
                .is_some_and(|cur| (cur - f64::from(cfg.audio.default_volume)).abs() < 1e-6)
        {
            let _ = mpv.set_property_string("volume", &format!("{vol:.0}"));
        }

        let initial_cache = InitialCacheProps {
            max_bytes: mpv.get_property_string("demuxer-max-bytes"),
            max_back_bytes: mpv.get_property_string("demuxer-max-back-bytes"),
            cache_secs: mpv.get_property_string("cache-secs"),
            disk: mpv.get_property_string("cache-on-disk"),
            directory: mpv.get_property_string("demuxer-cache-dir"),
        };

        let last_osd_dims = (
            mpv.get_property_i64("osd-width").unwrap_or(0),
            mpv.get_property_i64("osd-height").unwrap_or(0),
        );

        let base_tier = cfg.effective_tier();
        let mut governor = Governor::new(
            base_tier,
            cfg.hardware.drop_governor,
            cfg.hardware.battery_guard,
        );
        let initial_power = power::probe_power_source();
        if let GovernorAction::BatteryMode {
            disable_interpolation: true,
            ..
        } = governor.on_power_update(initial_power, cfg.video.smooth_pans)
        {
            let _ = mpv.set_property_string("interpolation", "no");
            let _ = mpv.set_property_string("video-sync", "audio");
        }
        let system_ram_mib = power::probe_total_ram_mib();
        let save_watch_history = mpv.get_property_flag("save-watch-history").unwrap_or(true);
        let worker = BackgroundWorker::spawn(mpv.waker());
        let now = Instant::now();

        let rt = Self {
            config_dir,
            volume_initialized: false,
            history: HistoryState::new(save_watch_history),
            shader_mode: cfg.video.shader_mode,
            acoustics_mode: cfg.audio.acoustics,
            smooth_pans: cfg.video.smooth_pans,
            sub_mode: cfg.subtitles.default_mode,
            dual_available: false,
            subs_ready_for_file: false,
            hud_visible: cfg.ui.render_hud,
            cfg,
            governor,
            prefs,
            sub_learner: SessionSubLearner::default(),
            worker,
            started_at: now,
            last_gov_sample: now,
            last_power_poll: now,
            file_loaded_at: None,
            pending_resize_at: None,
            last_osd_dims,
            cache_readjusted: false,
            gen_id: 0,
            search: SubSearchState::default(),
            manual_deband: None,
            ab_bypass: false,
            initial_cache,
            active_plan: None,
            active_cache: CacheDecision::inactive(),
            skip: SkipState::default(),
            system_ram_mib,
            config_error,
        };

        rt.refresh_history(mpv);
        rt.publish_telemetry(mpv);
        if let Some(err) = &rt.config_error {
            mpv.show_text(&format!("Neon config error, using defaults: {err}"), 6000);
        }
        rt
    }

    fn elapsed_secs(&self) -> f64 {
        self.started_at.elapsed().as_secs_f64()
    }

    fn on_file_loaded(&mut self, mpv: &MpvHandle) {
        self.subs_ready_for_file = false;
        self.gen_id = self.gen_id.wrapping_add(1);
        self.search.invalidate();
        self.manual_deband = None;
        self.ab_bypass = false;
        self.cache_readjusted = false;
        self.file_loaded_at = Some(Instant::now());
        self.pending_resize_at = None;
        self.last_osd_dims = (
            mpv.get_property_i64("osd-width").unwrap_or(0),
            mpv.get_property_i64("osd-height").unwrap_or(0),
        );
        self.skip.reset_for_file();

        let drops = mpv.frame_drops();
        self.governor.on_file_loaded(self.elapsed_secs(), drops);

        let path = mpv.get_property_string("path").unwrap_or_default();
        let is_net = is_network_path(&path);
        let has_forced_title = mpv
            .get_property_string("force-media-title")
            .is_some_and(|s| !s.trim().is_empty());
        if !has_forced_title {
            if is_net {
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
        if self.cfg.subtitles.smart_subs {
            self.apply_smart_subtitles(mpv);
        } else {
            self.refresh_dual_available(mpv);
        }
        self.subs_ready_for_file = true;
        self.init_skip_intervals(mpv);
        self.update_tracked_media(mpv);
        self.publish_telemetry(mpv);
    }

    fn on_end_file(&mut self, mpv: &MpvHandle) {
        self.history.save = mpv
            .get_property_flag("save-watch-history")
            .unwrap_or(self.history.save);
        self.persist_current_history();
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
        self.file_loaded_at = None;
        self.gen_id = self.gen_id.wrapping_add(1);
        self.search.invalidate();
        self.active_plan = None;
        self.pending_resize_at = None;
        self.dual_available = false;
        self.subs_ready_for_file = false;
        self.skip.reset_after_file();
        publish(
            mpv,
            "user-data/neon/skip",
            &SkipTelemetry {
                active: false,
                label: String::new(),
                end_time: 0.0,
            },
        );
        if self.active_cache.active {
            if let Some(ref val) = self.initial_cache.max_bytes {
                let _ = mpv.set_property_string("demuxer-max-bytes", val);
            }
            if let Some(ref val) = self.initial_cache.max_back_bytes {
                let _ = mpv.set_property_string("demuxer-max-back-bytes", val);
            }
            if let Some(ref val) = self.initial_cache.cache_secs {
                let _ = mpv.set_property_string("cache-secs", val);
            }
            if let Some(ref val) = self.initial_cache.disk {
                let _ = mpv.set_property_string("cache-on-disk", val);
            }
            if let Some(ref val) = self.initial_cache.directory {
                let _ = mpv.set_property_string("demuxer-cache-dir", val);
            }
            self.active_cache.active = false;
        }
        self.refresh_history(mpv);
        self.publish_telemetry(mpv);
    }

    fn apply_quality_plan(&mut self, mpv: &MpvHandle) {
        let (signals, metrics) = Self::collect_media_info(mpv);
        let config_dir = self.config_dir.clone();
        let plan = quality::build_quality_plan(
            self.governor.current_tier(),
            self.shader_mode,
            self.cfg.video.deband_mode,
            self.manual_deband,
            &signals,
            &metrics,
            |shader| {
                config_dir
                    .as_deref()
                    .is_some_and(|dir| resolve_shader_path(dir, shader).is_file())
            },
        );

        if !self.ab_bypass {
            apply_plan_to_mpv(mpv, &plan);
        }
        self.active_plan = Some(plan);
    }

    fn apply_smart_cache(&mut self, mpv: &MpvHandle, is_network: bool) {
        let is_image = mpv
            .get_property_flag("current-tracks/video/image")
            .unwrap_or(false)
            && !mpv
                .get_property_flag("current-tracks/video/albumart")
                .unwrap_or(false);
        let has_video = mpv.get_property_i64("vid").is_some();
        let has_audio = mpv.get_property_i64("aid").is_some();
        let duration_secs = mpv.get_property_f64("duration").unwrap_or(0.0);
        let file_size_bytes =
            neon_core::nonneg_i64_to_u64(mpv.get_property_i64("file-size").unwrap_or(0));

        let decision = cache::compute_cache(&CacheInput {
            enabled: self.cfg.cache.enabled,
            network_only: self.cfg.cache.network_only,
            is_network,
            is_image,
            is_audio_only: !has_video && has_audio,
            duration_secs,
            file_size_bytes,
            system_ram_mib: self.system_ram_mib,
            ram_override_mib: self.cfg.cache.ram_override_mib,
        });

        self.apply_cache_decision(mpv, decision);
    }

    fn apply_cache_decision(&mut self, mpv: &MpvHandle, mut decision: CacheDecision) {
        if decision.active {
            let _ = mpv.set_property_string("cache-on-disk", "no");
            let ram = match self.cfg.cache.ram_override_mib {
                0 => self.system_ram_mib,
                n => n,
            };
            let ceilings = cache::ram_ceilings(ram);
            decision.forward_mib = decision.forward_mib.min(ceilings.max_forward_mib);
            decision.back_mib = decision.back_mib.min(ceilings.max_back_mib);
            let fwd_bytes = decision.forward_mib * 1024 * 1024;
            let back_bytes = decision.back_mib * 1024 * 1024;
            let _ = mpv.set_property_string("demuxer-max-bytes", &fwd_bytes.to_string());
            let _ = mpv.set_property_string("demuxer-max-back-bytes", &back_bytes.to_string());
            let _ = mpv.set_property_string("cache-secs", &decision.cache_secs.to_string());
        }
        self.active_cache = decision;
    }

    fn refresh_dual_available(&mut self, mpv: &MpvHandle) {
        let (audio, _, subs) = parse_track_list(mpv);
        let cur_sid = mpv.get_property_i64("sid");
        let cur_sec = mpv.get_property_i64("secondary-sid");
        self.dual_available = is_dual_available(
            audio.as_ref(),
            &subs,
            cur_sid,
            cur_sec,
            &self.sub_learner,
            &self.cfg.subtitles.slang,
        );
    }

    fn apply_smart_subtitles(&mut self, mpv: &MpvHandle) {
        let (audio, _, subs) = parse_track_list(mpv);
        let cur_sid = mpv.get_property_i64("sid");
        let cur_sec = mpv.get_property_i64("secondary-sid");
        self.dual_available = is_dual_available(
            audio.as_ref(),
            &subs,
            cur_sid,
            cur_sec,
            &self.sub_learner,
            &self.cfg.subtitles.slang,
        );

        let sel = select_subtitles(
            self.sub_mode,
            audio.as_ref(),
            &subs,
            cur_sid,
            cur_sec,
            &self.sub_learner,
            &self.cfg.subtitles.slang,
        );
        self.sub_learner.record_auto_selection(sel.primary_sid);

        if self.sub_mode == SubtitleMode::Off {
            let _ = mpv.set_property_string("sid", "no");
            let _ = mpv.set_property_string("secondary-sid", "no");
            let _ = mpv.set_property_string("sub-visibility", "no");
            let _ = mpv.set_property_string("secondary-sub-visibility", "no");
            return;
        }

        match sel.primary_sid {
            Some(id) => {
                let _ = mpv.set_property_string("sid", &id.to_string());
                let _ = mpv.set_property_string("sub-visibility", "yes");
            }
            None => {
                let _ = mpv.set_property_string("sid", "no");
                let _ = mpv.set_property_string("sub-visibility", "no");
            }
        }
        match sel.secondary_sid {
            Some(id) => {
                let _ = mpv.set_property_string("secondary-sid", &id.to_string());
                let _ = mpv.set_property_string("secondary-sub-visibility", "yes");
            }
            None => {
                let _ = mpv.set_property_string("secondary-sid", "no");
                let _ = mpv.set_property_string("secondary-sub-visibility", "no");
            }
        }
    }

    fn init_skip_intervals(&mut self, mpv: &MpvHandle) {
        if !self.cfg.skip.enabled {
            return;
        }
        let duration = mpv.get_property_f64("duration").unwrap_or(0.0);
        let chapters = parse_chapters(mpv);
        self.skip
            .set_intervals(detect_chapter_skips(&chapters, duration));
        if self.skip.is_empty()
            && self.cfg.skip.aniskip
            && self
                .active_plan
                .as_ref()
                .is_some_and(|p| p.content_kind == ContentKind::Anime)
        {
            if let (Some(mal_id), Some(ep)) = (
                mpv.get_property_i64("user-data/neon/mal_id")
                    .and_then(|v| u64::try_from(v).ok()),
                mpv.get_property_i64("user-data/neon/episode")
                    .and_then(|v| u32::try_from(v).ok()),
            ) {
                self.worker.send(WorkerTask::LookupAniSkip {
                    gen_id: self.gen_id,
                    mal_id: Some(mal_id),
                    anime_title: None,
                    season: None,
                    episode: ep,
                    duration_secs: duration,
                });
            } else {
                let candidate = mpv
                    .get_property_string("filename")
                    .or_else(|| mpv.get_property_string("media-title"))
                    .unwrap_or_default();
                if let Some(parsed) = parse_anime_episode(&candidate) {
                    self.worker.send(WorkerTask::LookupAniSkip {
                        gen_id: self.gen_id,
                        mal_id: None,
                        anime_title: Some(parsed.title),
                        season: parsed.season,
                        episode: parsed.episode,
                        duration_secs: duration,
                    });
                }
            }
        }
    }

    fn handle_client_message(&mut self, mpv: &MpvHandle, args: &[String]) {
        let Some(cmd) = args.first().map(String::as_str) else {
            return;
        };
        match cmd {
            "neon-speed-toggle" => {
                let cur = mpv.get_property_f64("speed").unwrap_or(1.0);
                let next = self.prefs.toggle_speed(cur);
                let _ = mpv.set_property_string("speed", &format!("{next:.2}"));
                mpv.show_text(&format!("Speed: {next:.2}x"), 1200);
            }
            "neon-deband-toggle" => {
                let cur = mpv.get_property_flag("deband").unwrap_or(false);
                let next = !cur;
                self.manual_deband = Some(next);
                if let Some(plan) = &mut self.active_plan {
                    plan.deband = next;
                }
                let _ = mpv.set_property_string("deband", if next { "yes" } else { "no" });
                mpv.show_text(if next { "Deband: ON" } else { "Deband: OFF" }, 1200);
                self.publish_telemetry(mpv);
            }
            "neon-sub-mode-cycle" => {
                self.sub_mode = match self.sub_mode {
                    SubtitleMode::Primary => {
                        if self.dual_available {
                            SubtitleMode::Dual
                        } else {
                            SubtitleMode::Off
                        }
                    }
                    SubtitleMode::Dual => SubtitleMode::Off,
                    SubtitleMode::Off => SubtitleMode::Primary,
                };
                self.apply_smart_subtitles(mpv);
                mpv.show_text(&format!("Subtitles: {:?}", self.sub_mode), 1200);
                self.publish_telemetry(mpv);
            }
            "neon-set-sub-mode" => {
                if let Some(mode) = match args.get(1).map(String::as_str) {
                    Some("primary") => Some(SubtitleMode::Primary),
                    Some("dual") => Some(SubtitleMode::Dual),
                    Some("off") => Some(SubtitleMode::Off),
                    _ => None,
                } {
                    self.sub_mode = mode;
                    self.apply_smart_subtitles(mpv);
                    self.publish_telemetry(mpv);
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
                    self.shader_mode = mode;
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
                    self.acoustics_mode = mode;
                    let af = acoustics::lavfi_filter(self.acoustics_mode).unwrap_or("");
                    let _ = mpv.set_property_string("af", af);
                    mpv.show_text(
                        &format!("Acoustics: {}", acoustics::label(self.acoustics_mode)),
                        1200,
                    );
                    self.publish_telemetry(mpv);
                }
            }
            "neon-toggle-smooth-pans" => {
                self.smooth_pans = !self.smooth_pans;
                if self.smooth_pans {
                    let _ = mpv.set_property_string("video-sync", "display-resample");
                    let _ = mpv.set_property_string("interpolation", "yes");
                    let _ = mpv.set_property_string("tscale", "oversample");
                } else {
                    let _ = mpv.set_property_string("interpolation", "no");
                    let _ = mpv.set_property_string("video-sync", "audio");
                }
                mpv.show_text(
                    if self.smooth_pans {
                        "Smooth Pans: ON"
                    } else {
                        "Smooth Pans: OFF"
                    },
                    1200,
                );
                self.publish_telemetry(mpv);
            }
            "neon-skip-accept" => {
                let pos = mpv.get_property_f64("time-pos").unwrap_or(0.0);
                if let Some(interval) = self.skip.active_at(pos) {
                    let _ = mpv.command(&[
                        "seek",
                        &format!("{:.3}", interval.end_secs),
                        "absolute+exact",
                    ]);
                    mpv.show_text(&interval.label, 1200);
                }
            }
            "neon-ab-bypass" => {
                let on = args.get(1).is_some_and(|v| v == "on");
                if on && !self.ab_bypass {
                    self.ab_bypass = true;
                    let _ = mpv.set_property_string("glsl-shaders", "");
                    let _ = mpv.set_property_string("deband", "no");
                    self.publish_telemetry(mpv);
                } else if !on && self.ab_bypass {
                    self.ab_bypass = false;
                    if let Some(plan) = &self.active_plan {
                        apply_plan_to_mpv(mpv, plan);
                    }
                    self.publish_telemetry(mpv);
                }
            }
            "neon-hud-toggle" => {
                self.hud_visible = !self.hud_visible;
                self.publish_telemetry(mpv);
            }
            "neon-export-ab-clip" => {
                let a = mpv.get_property_f64("ab-loop-a");
                let b = mpv.get_property_f64("ab-loop-b");
                let path = mpv.get_property_string("path").unwrap_or_default();
                match (a, b) {
                    (Some(start), Some(end)) if end > start && !path.is_empty() => {
                        match default_clips_dir() {
                            Some(out_dir) => {
                                let mpv_dir = current_mpv_dir();
                                mpv.show_text("Exporting lossless A-B clip...", 1500);
                                if !self.worker.send(WorkerTask::ExportAbClip {
                                    media_path: path,
                                    start_secs: start,
                                    end_secs: end,
                                    out_dir,
                                    mpv_dir,
                                }) {
                                    mpv.show_text("Clip export unavailable: worker busy", 2200);
                                    self.publish_telemetry(mpv);
                                }
                            }
                            None => {
                                mpv.show_text("Cannot export clip: no home directory", 2200);
                            }
                        }
                    }
                    _ => {
                        mpv.show_text("Set A-B loop points first (Playback -> A-B Loop)", 1800);
                    }
                }
            }
            "neon-sub-search" => {
                let query = args.get(1).cloned().unwrap_or_default();
                self.handle_sub_search(mpv, query);
            }
            _ => {}
        }
    }

    fn handle_sub_search(&mut self, mpv: &MpvHandle, query: String) {
        if let Some(cues) = self.search.cached_cues() {
            let results = search_cues(cues, &query, 12);
            publish(
                mpv,
                "user-data/neon/search_results",
                &SearchTelemetry {
                    query,
                    status: "ready".to_string(),
                    results,
                },
            );
            return;
        }

        if !self.search.begin(query.clone(), Instant::now()) {
            return;
        }
        let Some((external_path, stream_index, is_bitmap)) = active_sub_extract_info(mpv) else {
            self.search.take_pending();
            publish(
                mpv,
                "user-data/neon/search_results",
                &SearchTelemetry {
                    query,
                    status: "No active subtitle track".to_string(),
                    results: Vec::new(),
                },
            );
            return;
        };
        let media_path = mpv.get_property_string("path").unwrap_or_default();
        publish(
            mpv,
            "user-data/neon/search_results",
            &SearchTelemetry {
                query,
                status: "loading".to_string(),
                results: Vec::new(),
            },
        );
        let queued = self.worker.send(WorkerTask::ExtractSubtitles {
            gen_id: self.search.generation(),
            media_path,
            external_path,
            stream_index,
            is_bitmap,
            mpv_dir: current_mpv_dir(),
        });
        if !queued {
            let query = self.search.take_pending();
            publish(
                mpv,
                "user-data/neon/search_results",
                &SearchTelemetry {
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
            match res {
                WorkerResult::HttpTitle { gen_id, title } if gen_id == self.gen_id => {
                    let _ = mpv.set_property_string("force-media-title", &title);
                    self.history.retitle(title);
                }
                WorkerResult::AniSkip { gen_id, intervals } if gen_id == self.gen_id => {
                    self.skip.adopt_if_empty(intervals);
                }
                WorkerResult::SubtitlesReady { gen_id, cues }
                    if gen_id == self.search.generation() =>
                {
                    let q = self.search.take_pending();
                    match cues {
                        Ok(parsed) => {
                            let results = search_cues(&parsed, &q, 12);
                            self.search.store_cues(parsed);
                            publish(
                                mpv,
                                "user-data/neon/search_results",
                                &SearchTelemetry {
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
                                    query: q,
                                    status: msg,
                                    results: Vec::new(),
                                },
                            );
                        }
                    }
                }
                WorkerResult::ClipExported { result } => match result {
                    Ok(path) => {
                        let name = path.file_name().map_or_else(
                            || path.to_string_lossy().into_owned(),
                            |n| n.to_string_lossy().into_owned(),
                        );
                        mpv.show_text(&format!("Saved clip: {name}"), 2500);
                    }
                    Err(e) => {
                        mpv.show_text(&e, 2500);
                    }
                },
                _ => {}
            }
        }
    }

    fn periodic_tick(&mut self, mpv: &MpvHandle) {
        if let Some(query) = self.search.expire(Instant::now()) {
            publish(
                mpv,
                "user-data/neon/search_results",
                &SearchTelemetry {
                    query,
                    status: "Subtitle search timed out, try again".to_string(),
                    results: Vec::new(),
                },
            );
            self.publish_telemetry(mpv);
        }
        self.prefs.flush_if_due();
        self.skip
            .check(mpv, self.cfg.skip.enabled, self.cfg.skip.auto_skip);

        if let Some(t) = self.pending_resize_at
            && t.elapsed() >= Duration::from_millis(250)
        {
            self.pending_resize_at = None;
            let cur_dims = (
                mpv.get_property_i64("osd-width").unwrap_or(0),
                mpv.get_property_i64("osd-height").unwrap_or(0),
            );
            if cur_dims != self.last_osd_dims && cur_dims.0 > 0 && cur_dims.1 > 0 {
                self.last_osd_dims = cur_dims;
                if self.file_loaded_at.is_some() {
                    self.apply_quality_plan(mpv);
                    self.publish_telemetry(mpv);
                }
            }
        }

        if self.last_gov_sample.elapsed().as_secs_f64() >= 2.0 {
            self.last_gov_sample = Instant::now();
            self.update_tracked_media(mpv);
            let paused = mpv.get_property_flag("pause").unwrap_or(false);
            let idle = mpv.get_property_flag("idle-active").unwrap_or(true);
            let drops = mpv.frame_drops();
            if let GovernorAction::StepDown { toast, .. } =
                self.governor
                    .on_sample(self.elapsed_secs(), paused, idle, drops)
            {
                self.apply_quality_plan(mpv);
                mpv.show_text(&toast, 2200);
                self.publish_telemetry(mpv);
            }
        }

        if self.last_power_poll.elapsed().as_secs_f64() >= 10.0 {
            self.last_power_poll = Instant::now();
            let src = power::probe_power_source();
            match self.governor.on_power_update(src, self.smooth_pans) {
                GovernorAction::BatteryMode {
                    disable_interpolation,
                    toast,
                    ..
                } => {
                    if disable_interpolation {
                        let _ = mpv.set_property_string("interpolation", "no");
                        let _ = mpv.set_property_string("video-sync", "audio");
                    }
                    self.apply_quality_plan(mpv);
                    mpv.show_text(&toast, 2200);
                    self.publish_telemetry(mpv);
                }
                GovernorAction::AcRestored {
                    restore_smooth_pans,
                    toast,
                    ..
                } => {
                    if restore_smooth_pans {
                        let _ = mpv.set_property_string("video-sync", "display-resample");
                        let _ = mpv.set_property_string("interpolation", "yes");
                        let _ = mpv.set_property_string("tscale", "oversample");
                    }
                    self.apply_quality_plan(mpv);
                    mpv.show_text(&toast, 2200);
                    self.publish_telemetry(mpv);
                }
                _ => {}
            }
        }

        // Media bitrate, not network read throughput, determines cache duration.
        if !self.cache_readjusted
            && self.active_cache.active
            && self
                .file_loaded_at
                .is_some_and(|t| t.elapsed().as_secs() >= 30)
        {
            if let Some(rate) = media_bytes_per_sec(
                mpv.get_property_f64("video-bitrate"),
                mpv.get_property_f64("audio-bitrate"),
            ) {
                self.cache_readjusted = true;
                if let Some(updated) = cache::readjust_upward(
                    &self.active_cache,
                    rate,
                    self.system_ram_mib,
                    self.cfg.cache.ram_override_mib,
                ) {
                    self.apply_cache_decision(mpv, updated);
                    self.publish_telemetry(mpv);
                }
            } else if self
                .file_loaded_at
                .is_some_and(|t| t.elapsed().as_secs() >= 90)
            {
                self.cache_readjusted = true;
            }
        }
    }

    fn collect_media_info(mpv: &MpvHandle) -> (MediaSignals, VideoMetrics) {
        let (_, audio_langs, subs) = parse_track_list(mpv);
        let sub_codecs = subs.into_iter().map(|s| s.codec).collect();
        let chapter_titles = parse_chapters(mpv).into_iter().map(|c| c.title).collect();
        let filename = mpv.get_property_string("filename").unwrap_or_default();
        let duration_secs = mpv.get_property_f64("duration").unwrap_or(0.0);
        let fps = mpv
            .get_property_f64("container-fps")
            .or_else(|| mpv.get_property_f64("estimated-vf-fps"))
            .unwrap_or(0.0);

        let signals = MediaSignals {
            audio_langs,
            sub_codecs,
            chapter_titles,
            filename,
            duration_secs,
            fps,
        };

        let metrics = VideoMetrics {
            video_w: neon_core::nonneg_i64_to_u32(
                mpv.get_property_i64("video-params/w").unwrap_or(0),
            ),
            video_h: neon_core::nonneg_i64_to_u32(
                mpv.get_property_i64("video-params/h").unwrap_or(0),
            ),
            display_w: neon_core::nonneg_i64_to_u32(mpv.get_property_i64("osd-width").unwrap_or(0)),
            display_h: neon_core::nonneg_i64_to_u32(
                mpv.get_property_i64("osd-height").unwrap_or(0),
            ),
            fps,
            file_size_bytes: neon_core::nonneg_i64_to_u64(
                mpv.get_property_i64("file-size").unwrap_or(0),
            ),
            duration_secs,
            video_bitrate_bps: mpv.get_property_f64("video-bitrate").unwrap_or(0.0),
            codec: mpv.get_property_string("video-codec").unwrap_or_default(),
            pixel_format: mpv
                .get_property_string("video-params/hw-pixelformat")
                .or_else(|| mpv.get_property_string("video-params/pixelformat"))
                .unwrap_or_default(),
        };

        (signals, metrics)
    }

    fn update_tracked_media(&mut self, mpv: &MpvHandle) {
        if self.file_loaded_at.is_none() {
            return;
        }
        let path = mpv.get_property_string("path").unwrap_or_default();
        if path.is_empty() {
            return;
        }
        let title = mpv
            .get_property_string("media-title")
            .filter(|t| !t.trim().is_empty())
            .or_else(|| clean_local_basename(&path))
            .unwrap_or_else(|| path.clone());
        let time_pos = mpv.get_property_f64("time-pos").unwrap_or(0.0).max(0.0);
        let duration = mpv.get_property_f64("duration").unwrap_or(0.0).max(0.0);
        self.history.track(TrackedMedia {
            path,
            title,
            time_pos,
            duration,
        });
    }

    fn persist_current_history(&mut self) {
        self.history.persist(self.config_dir.as_deref());
    }

    fn refresh_history(&self, mpv: &MpvHandle) {
        let entries = HistoryState::entries(self.config_dir.as_deref());
        publish(mpv, "user-data/neon/history", &entries);
    }

    fn publish_telemetry(&self, mpv: &MpvHandle) {
        let drops = mpv.frame_drops();
        let hwdec = mpv
            .get_property_string("hwdec-current")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "sw".to_string());
        let vw = mpv.get_property_i64("video-params/w").unwrap_or(0);
        let vh = mpv.get_property_i64("video-params/h").unwrap_or(0);
        let dw = mpv.get_property_i64("osd-width").unwrap_or(0);
        let dh = mpv.get_property_i64("osd-height").unwrap_or(0);
        let resolution = resolution_label(vw, vh, dw, dh);
        let power_str = power_label(self.governor.power_source());
        let (content_kind, shaders, deband, effective_bpp) = match &self.active_plan {
            Some(p) => (
                p.content_kind.as_str().to_string(),
                shader_names(&p.shaders),
                p.deband,
                p.effective_bpp,
            ),
            None => (
                ContentKind::Unknown.as_str().to_string(),
                Vec::new(),
                false,
                None,
            ),
        };

        publish(
            mpv,
            "user-data/neon/state",
            &LiveTelemetry {
                tier: self.governor.current_tier().as_str().to_string(),
                shader_mode: format!("{:?}", self.shader_mode).to_ascii_lowercase(),
                content_kind,
                shaders,
                deband,
                effective_bpp,
                drops,
                power: power_str.to_string(),
                acoustics: format!("{:?}", self.acoustics_mode).to_ascii_lowercase(),
                smooth_pans: self.smooth_pans,
                sub_mode: format!("{:?}", self.sub_mode).to_ascii_lowercase(),
                dual_available: self.dual_available,
                idle_hub: self.cfg.ui.idle_hub,
                hub_history: self.cfg.ui.hub_history,
                accent_color: self.cfg.ui.accent_color.clone(),
                hud_visible: self.hud_visible,
                ab_bypass: self.ab_bypass,
                hwdec,
                resolution,
                cache: self.active_cache.clone(),
                config_error: self.config_error.clone(),
                property_failures: mpv.property_failures(),
                last_property_failure: mpv.last_property_failure(),
                worker_drops: self.worker.dropped(),
                overridden_properties: mpv.overridden_properties(),
            },
        );
    }
}

fn load_config_dir(dir: &Path) -> (NeonConfig, Option<String>) {
    match std::fs::read_to_string(dir.join("neon.toml")) {
        Ok(text) => match NeonConfig::from_toml_str(&text) {
            Ok(cfg) => (cfg, None),
            Err(e) => (NeonConfig::default(), Some(e.to_string())),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (NeonConfig::default(), None),
        Err(e) => (
            NeonConfig::default(),
            Some(format!("failed to read neon.toml: {e}")),
        ),
    }
}

fn current_mpv_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
}

fn apply_plan_to_mpv(mpv: &MpvHandle, plan: &QualityPlan) {
    let sep = if cfg!(target_os = "windows") {
        ";"
    } else {
        ":"
    };
    let joined = plan.shaders.join(sep);
    let _ = mpv.set_property_string("glsl-shaders", &joined);
    let _ = mpv.set_property_string("scale", plan.scale);
    let _ = mpv.set_property_string("cscale", plan.cscale);
    let _ = mpv.set_property_string("dscale", plan.dscale);
    let _ = mpv.set_property_string(
        "linear-downscaling",
        if plan.linear_downscaling { "yes" } else { "no" },
    );
    let _ = mpv.set_property_string("deband", if plan.deband { "yes" } else { "no" });
}

fn resolve_shader_path(config_dir: &Path, mpv_path: &str) -> PathBuf {
    if let Some(rest) = mpv_path.strip_prefix("~~/") {
        config_dir.join(rest)
    } else {
        PathBuf::from(mpv_path)
    }
}

fn is_network_path(path: &str) -> bool {
    let clean = path.strip_prefix("ytdl://").unwrap_or(path);
    clean.starts_with("http://") || clean.starts_with("https://")
}

fn parse_track_list(mpv: &MpvHandle) -> (Option<AudioTrack>, Vec<String>, Vec<SubTrack>) {
    let mut selected_audio: Option<AudioTrack> = None;
    let mut audio_langs = Vec::new();
    let mut subs = Vec::new();
    let Some(val) = mpv.get_property_json("track-list") else {
        return (None, audio_langs, subs);
    };
    let Some(arr) = val.as_array() else {
        return (None, audio_langs, subs);
    };
    for item in arr {
        let kind = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let id = item
            .get("id")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0);
        let lang = item
            .get("lang")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let title = item
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let selected = item
            .get("selected")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);

        if kind == "audio" {
            if !lang.is_empty() {
                audio_langs.push(lang.clone());
            }
            if selected {
                selected_audio = Some(AudioTrack {
                    id,
                    lang,
                    title,
                    selected,
                });
            }
        } else if kind == "sub" {
            subs.push(SubTrack {
                id,
                lang,
                title,
                codec: item
                    .get("codec")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                default: item
                    .get("default")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                forced: item
                    .get("forced")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                hearing_impaired: item
                    .get("hearing-impaired")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                external: item
                    .get("external")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                selected,
            });
        }
    }
    (selected_audio, audio_langs, subs)
}

fn media_bytes_per_sec(video: Option<f64>, audio: Option<f64>) -> Option<f64> {
    let rate: f64 = [video, audio]
        .into_iter()
        .flatten()
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| v / 8.0)
        .sum();
    (rate.is_finite() && rate > 0.0).then_some(rate)
}

fn active_sub_extract_info(mpv: &MpvHandle) -> Option<(Option<String>, usize, bool)> {
    let sid = mpv.get_property_i64("sid")?;
    let val = mpv.get_property_json("track-list")?;
    subtitle_extract_info(&val, sid)
}

fn subtitle_extract_info(
    val: &serde_json::Value,
    sid: i64,
) -> Option<(Option<String>, usize, bool)> {
    let item = val.as_array()?.iter().find(|item| {
        item.get("type").and_then(|v| v.as_str()) == Some("sub")
            && item.get("id").and_then(serde_json::Value::as_i64) == Some(sid)
    })?;
    let codec = item
        .get("codec")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_bitmap = codec.contains("pgs")
        || codec.contains("dvd_subtitle")
        || codec.contains("vobsub")
        || codec.contains("dvb");
    if item
        .get("external")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        let path = item.get("external-filename")?.as_str()?;
        return (!path.is_empty()).then(|| (Some(path.to_string()), 0, is_bitmap));
    }
    let stream_index = usize::try_from(item.get("ff-index")?.as_u64()?).ok()?;
    Some((None, stream_index, is_bitmap))
}

fn parse_chapters(mpv: &MpvHandle) -> Vec<Chapter> {
    let Some(val) = mpv.get_property_json("chapter-list") else {
        return Vec::new();
    };
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .map(|c| Chapter {
            title: c
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            start_secs: c
                .get("time")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(0.0),
        })
        .collect()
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

    mpv.observe_property(1, "volume", MPV_FORMAT_DOUBLE);
    mpv.observe_property(2, "sid", MPV_FORMAT_INT64);
    mpv.observe_property(3, "aid", MPV_FORMAT_INT64);
    mpv.observe_property(4, "idle-active", MPV_FORMAT_FLAG);
    mpv.observe_property(5, "osd-width", MPV_FORMAT_INT64);
    mpv.observe_property(6, "osd-height", MPV_FORMAT_INT64);

    let mut rt = PluginRuntime::new(&mpv);

    let mut wait_failed = false;
    loop {
        let ev = match mpv.wait_event(0.25) {
            Ok(ev) => ev,
            Err(()) => {
                eprintln!("neon: mpv_wait_event returned null; plugin exiting with error");
                wait_failed = true;
                break;
            }
        };
        match ev {
            OwnedMpvEvent::Shutdown => break,
            OwnedMpvEvent::FileLoaded => rt.on_file_loaded(&mpv),
            OwnedMpvEvent::EndFile => rt.on_end_file(&mpv),
            OwnedMpvEvent::VideoReconfig if rt.file_loaded_at.is_some() => {
                rt.apply_quality_plan(&mpv);
                rt.publish_telemetry(&mpv);
            }
            OwnedMpvEvent::Seek => {
                let drops = mpv.frame_drops();
                rt.governor.on_seek(rt.elapsed_secs(), drops);
                rt.update_tracked_media(&mpv);
            }
            OwnedMpvEvent::PlaybackRestart => {
                rt.update_tracked_media(&mpv);
            }
            OwnedMpvEvent::PropertyChange(name) => match name.as_str() {
                "volume" => {
                    if !rt.volume_initialized {
                        rt.volume_initialized = true;
                    } else if let Some(v) = mpv.get_property_f64("volume") {
                        rt.prefs.set_volume(v);
                    }
                }
                "sid" => {
                    rt.search.invalidate();
                    if rt.subs_ready_for_file
                        && rt.file_loaded_at.is_some()
                        && let Some(sid) = mpv.get_property_i64("sid")
                    {
                        let (audio, _, subs) = parse_track_list(&mpv);
                        if let Some(track) = subs.iter().find(|s| s.id == sid) {
                            let cls = classify_audio(audio.as_ref());
                            rt.sub_learner.on_user_sid_change(cls, track);
                        }
                    }
                }
                "aid" => {
                    if rt.subs_ready_for_file
                        && rt.file_loaded_at.is_some()
                        && rt.cfg.subtitles.smart_subs
                    {
                        rt.apply_smart_subtitles(&mpv);
                        rt.publish_telemetry(&mpv);
                    }
                }
                "idle-active" if mpv.get_property_flag("idle-active").unwrap_or(false) => {
                    rt.refresh_history(&mpv);
                }
                "osd-width" | "osd-height" => {
                    rt.pending_resize_at = Some(Instant::now());
                }
                _ => {}
            },
            OwnedMpvEvent::ClientMessage(args) => {
                rt.handle_client_message(&mpv, &args);
            }
            OwnedMpvEvent::Timeout | OwnedMpvEvent::VideoReconfig | OwnedMpvEvent::Other(_) => {}
        }

        rt.drain_worker_results(&mpv);
        rt.periodic_tick(&mpv);
    }

    rt.persist_current_history();
    rt.prefs.flush_now();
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
    fn subtitle_search_uses_primary_id_and_absolute_ffmpeg_index() {
        let tracks = serde_json::json!([
            {"type":"sub", "id":2, "selected":true, "ff-index":5, "codec":"ass"},
            {"type":"audio", "id":3, "ff-index":1},
            {"type":"sub", "id":3, "selected":true, "ff-index":8, "codec":"subrip"},
            {"type":"sub", "id":4, "external":true},
            {"type":"sub", "id":5, "codec":"ass"}
        ]);
        assert_eq!(subtitle_extract_info(&tracks, 3), Some((None, 8, false)));
        assert_eq!(subtitle_extract_info(&tracks, 4), None);
        assert_eq!(subtitle_extract_info(&tracks, 5), None);
    }

    #[test]
    fn config_typo_surfaces_error_instead_of_silent_defaults() {
        let dir = std::env::temp_dir().join(format!("neon-config-typo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (cfg, err) = load_config_dir(&dir);
        assert_eq!(cfg, NeonConfig::default());
        assert!(err.is_none());
        std::fs::write(dir.join("neon.toml"), "[video]\nsmooth_pan = true\n").unwrap();
        let (cfg, err) = load_config_dir(&dir);
        assert_eq!(cfg, NeonConfig::default());
        assert!(err.is_some_and(|e| e.contains("smooth_pan")));
        std::fs::write(dir.join("neon.toml"), "[video]\nsmooth_pans = true\n").unwrap();
        let (cfg, err) = load_config_dir(&dir);
        assert!(cfg.video.smooth_pans);
        assert!(err.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clips_dir_never_falls_back_to_cwd() {
        assert_eq!(clips_dir_from(None), None);
        assert_eq!(clips_dir_from(Some(PathBuf::from("."))), None);
        assert_eq!(clips_dir_from(Some(PathBuf::from(""))), None);
        assert_eq!(clips_dir_from(Some(PathBuf::from("relative/home"))), None);
        assert_eq!(
            first_absolute_home([Some("".into()), Some("/home/user".into())]),
            Some(PathBuf::from("/home/user"))
        );
        assert_eq!(first_absolute_home([Some("relative".into()), None]), None);
        let home = std::env::temp_dir();
        assert_eq!(
            clips_dir_from(Some(home.clone())),
            Some(home.join("Videos").join("neon-clips"))
        );
    }

    #[test]
    fn cache_rate_uses_media_bits_per_second_and_ignores_missing_values() {
        assert_eq!(
            media_bytes_per_sec(Some(8_000_000.0), Some(128_000.0)),
            Some(1_016_000.0)
        );
        assert_eq!(media_bytes_per_sec(Some(f64::NAN), None), None);
        assert_eq!(media_bytes_per_sec(None, Some(128_000.0)), Some(16_000.0));
    }
}
