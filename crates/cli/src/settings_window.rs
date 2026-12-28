use crate::{InstallPaths, check, provision, settings, setup};
use clap::ValueEnum;
use eframe::egui::{self, Color32, RichText};
use neon_core::config::sparse::{
    ResolvedConfig, SETTINGS_DESCRIPTORS, SettingDescriptor, SettingSource, SettingTrace,
};
use serde_json::Value;
use std::sync::mpsc::{self, Receiver};

mod visual;
use visual::dialog_frame;
use visual::{
    about_link, accent, add_path_fonts, bundled_fonts, centered_column, hairline, heading_family,
    line_color, nav_icon, nav_row, path_family, primary, search_icon, section, settings_icon,
    settings_surface, style, switch, ui_accent,
};

#[derive(Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum Page {
    #[default]
    Playback,
    Picture,
    #[value(name = "audio", alias = "sound")]
    Sound,
    Subtitles,
    Controls,
    Streaming,
    Privacy,
    Appearance,
    Updates,
    Configuration,
    About,
}

impl Page {
    const ALL: [Self; 11] = [
        Self::Playback,
        Self::Picture,
        Self::Sound,
        Self::Subtitles,
        Self::Controls,
        Self::Streaming,
        Self::Privacy,
        Self::Appearance,
        Self::Updates,
        Self::Configuration,
        Self::About,
    ];
    fn name(self) -> &'static str {
        match self {
            Self::Playback => "Playback",
            Self::Picture => "Picture",
            Self::Sound => "Audio",
            Self::Subtitles => "Subtitles",
            Self::Controls => "Controls",
            Self::Streaming => "Streaming",
            Self::Privacy => "Privacy",
            Self::Appearance => "Appearance",
            Self::Updates => "Updates",
            Self::Configuration => "Configuration",
            Self::About => "About",
        }
    }
    // Each visible preference belongs to exactly one page section. Device-only
    // values stay out of the ordinary Settings controls.
    fn groups(self) -> &'static [(&'static str, &'static [&'static str])] {
        match self {
            Self::Playback => &[
                ("Chapters and skipping", &["skip.enabled", "skip.auto_skip"]),
                ("Player home", &["ui.idle_hub"]),
            ],
            Self::Picture => &[
                ("Rendering", &["hardware.tier"]),
                (
                    "Image processing",
                    &[
                        "video.shader_mode",
                        "video.deband_mode",
                        "video.smooth_pans",
                        "video.icc_auto",
                    ],
                ),
                (
                    "Playback protection",
                    &["hardware.drop_governor", "hardware.battery_guard"],
                ),
            ],
            Self::Sound => &[
                ("Listening", &["audio.acoustics"]),
                (
                    "Playback defaults",
                    &["audio.alang", "audio.default_volume"],
                ),
            ],
            Self::Subtitles => &[
                (
                    "Language and selection",
                    &[
                        "subtitles.slang",
                        "subtitles.smart_subs",
                        "subtitles.always_dialogue",
                        "subtitles.prefer_accessibility",
                        "subtitles.allow_translation_second",
                        "subtitles.dubtitles_only",
                    ],
                ),
                (
                    "Presentation",
                    &["subtitles.default_mode", "subtitles.secondary_position"],
                ),
                ("Typography", &["subtitles.font", "subtitles.font_size"]),
            ],
            Self::Controls => &[("Input", &["input.preset"])],
            Self::Streaming => &[
                (
                    "Buffering",
                    &["cache.enabled", "cache.network_only", "cache.disk_buffer"],
                ),
                ("Advanced", &["cache.ram_override_mib"]),
            ],
            Self::Privacy => &[
                ("Playback history", &["ui.hub_history", "ui.show_recent"]),
                ("Online services", &["skip.aniskip"]),
            ],
            Self::Appearance => &[("Player", &["ui.accent_color", "ui.render_hud"])],
            Self::Updates => &[("Release preferences", &["updates.channel"])],
            Self::Configuration | Self::About => &[],
        }
    }
    fn for_key(key: &str) -> Self {
        match key {
            "ui.hub_history" | "ui.show_recent" | "skip.aniskip" => Self::Privacy,
            "ui.idle_hub" => Self::Playback,
            _ => match key.split_once('.').map(|(section, _)| section) {
                Some("hardware" | "video") => Self::Picture,
                Some("audio") => Self::Sound,
                Some("subtitles") => Self::Subtitles,
                Some("input") => Self::Controls,
                Some("cache") => Self::Streaming,
                Some("skip") => Self::Playback,
                Some("ui") => Self::Appearance,
                Some("updates") => Self::Updates,
                _ => Self::Configuration,
            },
        }
    }
}

fn label(key: &str) -> &str {
    match key {
        "hardware.tier" => "Quality profile",
        "hardware.battery_guard" => "Battery guard",
        "hardware.drop_governor" => "Protect playback",
        "video.shader_mode" => "Picture mode",
        "video.deband_mode" => "Debanding",
        "video.smooth_pans" => "Smooth pans",
        "video.icc_auto" => "Display ICC profile",
        "audio.acoustics" => "Listening profile",
        "audio.alang" => "Audio languages",
        "audio.default_volume" => "Startup volume",
        "subtitles.slang" => "Subtitle languages",
        "subtitles.smart_subs" => "Smart subtitles",
        "subtitles.always_dialogue" => "Full dialogue",
        "subtitles.prefer_accessibility" => "Accessibility cues",
        "subtitles.allow_translation_second" => "Second translation",
        "subtitles.dubtitles_only" => "Explicit dub captions",
        "subtitles.default_mode" => "Subtitle mode",
        "subtitles.secondary_position" => "Secondary position",
        "subtitles.font" => "Fallback font",
        "subtitles.font_size" => "Text size",
        "cache.enabled" => "Adaptive cache",
        "cache.network_only" => "Network streams only",
        "cache.disk_buffer" => "Temporary disk buffer",
        "cache.ram_override_mib" => "RAM estimate (MiB)",
        "skip.enabled" => "Chapter detection",
        "skip.aniskip" => "Online skip lookups",
        "skip.auto_skip" => "Automatic skipping",
        "ui.accent_color" => "Player accent",
        "ui.idle_hub" => "Show home when idle",
        "ui.hub_history" => "Remember playback",
        "ui.show_recent" => "Show recent items",
        "ui.render_hud" => "Playback details overlay",
        "input.preset" => "Control preset",
        "updates.channel" => "Release channel",
        _ => key,
    }
}

fn search_terms_match(text: &str, query: &str) -> bool {
    let text = text.to_lowercase();
    query.split_whitespace().all(|word| text.contains(word))
}

fn matches_search(desc: &SettingDescriptor, query: &str, effective: Option<&str>) -> bool {
    let choices = if desc.accepted_values.contains(" | ") {
        desc.accepted_values
    } else {
        ""
    };
    let effective = effective.unwrap_or_default();
    search_terms_match(
        &format!(
            "{} {} {} {} {} {} {} {} {}",
            desc.key,
            label(desc.key),
            summary(desc),
            desc.summary,
            Page::for_key(desc.key).name(),
            choices,
            preference_help(desc).unwrap_or(""),
            effective,
            display(effective),
        ),
        query,
    )
}

const SEGMENT_PADDING: f32 = 5.0;
const SEGMENT_GAP: f32 = 2.0;
const SEGMENT_FRAME: f32 = 6.0;

fn tier_control_width(ui: &egui::Ui) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let label_width = ["Auto", "Lite", "Balanced", "High"]
        .iter()
        .map(|label| {
            ui.painter()
                .layout_no_wrap((*label).to_owned(), font.clone(), ui.visuals().text_color())
                .size()
                .x
        })
        .fold(0.0_f32, f32::max);
    let cell = (label_width + 2.0 * SEGMENT_PADDING).ceil() + 1.0;
    (4.0 * cell + 3.0 * SEGMENT_GAP + SEGMENT_FRAME).max(248.0)
}

fn language_picker_width(ui: &egui::Ui, summary: &str) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let measure = |text: &str| {
        ui.painter()
            .layout_no_wrap(text.to_owned(), font.clone(), ui.visuals().text_color())
            .size()
            .x
    };
    // Native button text, chevron, their gap, and both padding edges. Longer
    // ordered lists remain bounded and expose their full value on hover.
    (measure(summary)
        + measure("›")
        + ui.spacing().item_spacing.x
        + 2.0 * ui.spacing().button_padding.x
        + 2.0)
        .ceil()
        .clamp(150.0, 220.0)
}

fn content_column_width(available: f32) -> f32 {
    (available - 12.0).clamp(1.0, 650.0)
}

fn reveal_focus(response: egui::Response) -> egui::Response {
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    response
}

fn close_clipped_popup(ui: &egui::Ui, response: &egui::Response, popup: egui::Id) {
    if !response.interact_rect.contains(response.rect.center())
        && egui::Popup::is_id_open(ui.ctx(), popup)
    {
        egui::Popup::close_id(ui.ctx(), popup);
        ui.ctx().request_repaint();
    }
}

fn preference_note(
    key: &str,
    cfg: &neon_core::config::NeonConfig,
    query: &str,
) -> Option<&'static str> {
    let parent_hidden = |parent: &str| {
        !query.is_empty()
            && SETTINGS_DESCRIPTORS
                .iter()
                .find(|desc| desc.key == parent)
                .is_some_and(|desc| !matches_search(desc, query, None))
    };
    match key {
        "skip.auto_skip" | "skip.aniskip" if !cfg.skip.enabled => {
            Some("Inactive until chapter detection is on.")
        }
        "ui.show_recent" if !cfg.ui.hub_history => Some("Inactive while playback history is off."),
        "ui.show_recent" if !cfg.ui.idle_hub => Some("Inactive while the idle home is off."),
        "cache.enabled" if !cfg.cache.enabled => {
            Some("Adaptive sizing and temporary disk buffering are inactive.")
        }
        "cache.network_only" | "cache.disk_buffer" | "cache.ram_override_mib"
            if parent_hidden("cache.enabled") && !cfg.cache.enabled =>
        {
            Some("Inactive while adaptive cache is off.")
        }
        "subtitles.smart_subs" if !cfg.subtitles.smart_subs => {
            Some("Automatic role preferences and startup subtitle mode are inactive.")
        }
        "subtitles.default_mode"
            if parent_hidden("subtitles.smart_subs") && !cfg.subtitles.smart_subs =>
        {
            Some("Inactive while smart subtitles are off.")
        }
        "subtitles.default_mode"
            if cfg.subtitles.smart_subs
                && cfg.subtitles.slang.is_empty()
                && cfg.subtitles.default_mode == neon_core::config::SubtitleMode::Dual =>
        {
            Some("Dual needs preferred subtitle languages.")
        }
        "subtitles.default_mode"
            if cfg.subtitles.smart_subs
                && cfg.subtitles.default_mode == neon_core::config::SubtitleMode::Off =>
        {
            Some("Starts with subtitles off; role preferences apply when enabled.")
        }
        "subtitles.always_dialogue"
        | "subtitles.prefer_accessibility"
        | "subtitles.allow_translation_second"
        | "subtitles.dubtitles_only"
            if parent_hidden("subtitles.smart_subs") && !cfg.subtitles.smart_subs =>
        {
            Some("Automatic role selection is inactive while smart subtitles are off.")
        }
        "subtitles.always_dialogue"
        | "subtitles.prefer_accessibility"
        | "subtitles.allow_translation_second"
        | "subtitles.dubtitles_only"
            if parent_hidden("subtitles.default_mode")
                && cfg.subtitles.smart_subs
                && cfg.subtitles.default_mode == neon_core::config::SubtitleMode::Off =>
        {
            Some("Applies when subtitles are enabled.")
        }
        _ => None,
    }
}

fn display(value: &str) -> String {
    let parsed = serde_json::from_str::<Value>(value);
    match parsed {
        Ok(Value::Bool(value)) => if value { "On" } else { "Off" }.into(),
        Ok(Value::String(value)) => humanize(&value),
        Ok(Value::Array(list)) => setup::language_summary(
            &list
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect::<Vec<_>>(),
        ),
        _ => value.to_owned(),
    }
}

fn humanize(value: &str) -> String {
    if value == "potplayer" {
        return "PotPlayer".into();
    }
    let mut chars = value.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

fn calibration_command(root: &std::path::Path, command: &str) -> Option<String> {
    let args = command.strip_prefix("neon ")?;
    let path = root.to_str()?;
    if path.chars().any(char::is_control) {
        return None;
    }
    #[cfg(windows)]
    let escaped = path.replace('\'', "''");
    #[cfg(not(windows))]
    let escaped = path.replace('\'', "'\\''");
    Some(format!("neon --dir '{escaped}' {args}"))
}

fn pinned(trace: &SettingTrace) -> bool {
    matches!(
        trace.source,
        SettingSource::UserPin | SettingSource::MigratedPin
    )
}

fn summary(desc: &SettingDescriptor) -> &str {
    match desc.key {
        "hardware.tier" => "Automatic recommendation or a fixed limit.",
        "hardware.drop_governor" => "Reduce optional processing when rendering can't keep up.",
        "hardware.battery_guard" => "Cap at Lite and suspend smoothing while unplugged.",
        "video.shader_mode" => "Adapt to the source, or choose a fixed processing mode.",
        "video.deband_mode" => "Enable by default outside Purist. Toggle per file.",
        "video.smooth_pans" => "Optional motion interpolation.",
        "video.icc_auto" => "Use the display profile when available.",
        _ => desc.summary,
    }
}

fn visible_description(key: &str) -> bool {
    matches!(
        key,
        "cache.ram_override_mib" | "skip.aniskip" | "cache.disk_buffer" | "ui.hub_history"
    )
}

fn preference_help(desc: &SettingDescriptor) -> Option<&str> {
    match desc.key {
        "video.shader_mode" => Some(
            "Automatic adapts to content. Purist uses conventional scaling without enhancement shaders or debanding. Anime and Cinema select animation or live-action processing when the source, display size and quality tier qualify.",
        ),
        "hardware.tier" => Some(
            "Auto uses workload measurements when they match. Fixed tiers set a quality limit; the playback governor can still reduce optional processing.",
        ),
        "video.deband_mode" => Some(
            "Smooth color gradients to reduce visible banding. Purist keeps debanding off; you can change it per file.",
        ),
        "video.smooth_pans" => {
            Some("Uses motion interpolation to smooth pans. This can change how motion looks.")
        }
        "video.icc_auto" => {
            Some("Use the display's ICC profile, when available, for color management.")
        }
        "subtitles.smart_subs"
        | "subtitles.always_dialogue"
        | "subtitles.prefer_accessibility"
        | "subtitles.allow_translation_second"
        | "subtitles.dubtitles_only"
        | "hardware.drop_governor"
        | "hardware.battery_guard"
        | "audio.acoustics"
        | "cache.enabled"
        | "cache.network_only"
        | "skip.enabled"
        | "skip.auto_skip"
        | "ui.render_hud"
        | "input.preset"
        | "updates.channel" => Some(summary(desc)),
        _ => None,
    }
}

fn choice_label(value: &str) -> String {
    if value == "auto" {
        "Automatic".into()
    } else {
        humanize(value)
    }
}

pub fn open(paths: &InstallPaths, page: Page) -> Result<(), String> {
    let draft = settings::Draft::open(paths)?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1060.0, 710.0])
            .with_min_inner_size([560.0, 440.0])
            .with_icon(settings_icon())
            .with_app_id("net.eithon.neon.settings"),
        ..Default::default()
    };
    eframe::run_native(
        "Neon Settings",
        options,
        Box::new(move |cc| {
            style(&cc.egui_ctx);
            Ok(Box::new(App::new(draft, page, &cc.egui_ctx)))
        }),
    )
    .map_err(|e| format!("Cannot open Settings: {e}. Use neon settings --terminal."))
}

#[derive(Clone, Copy)]
enum Dialog {
    Review,
    Close,
    Generated(settings::ConfigFile),
    Discard,
    Font,
    Transfer { import: bool },
    Notices,
}

struct LanguageEdit {
    key: String,
    codes: Vec<String>,
    query: String,
}

const NOTICES: &str = include_str!("../../../THIRD_PARTY_NOTICES.txt");

struct CheckResult {
    report: check::Report,
    versions: Option<provision::Versions>,
    player: Option<String>,
}

struct BundledPreviewFace {
    label: &'static str,
    filename: &'static str,
    postscript: &'static str,
    weight: fontdb::Weight,
}

const BUNDLED_PREVIEW_FACES: &[BundledPreviewFace] = &[
    BundledPreviewFace {
        label: "Inter Medium",
        filename: "Inter-Medium.ttf",
        postscript: "Inter-Medium",
        weight: fontdb::Weight::MEDIUM,
    },
    BundledPreviewFace {
        label: "Inter SemiBold",
        filename: "Inter-SemiBold.ttf",
        postscript: "Inter-SemiBold",
        weight: fontdb::Weight::SEMIBOLD,
    },
    BundledPreviewFace {
        label: "JetBrains Mono Medium",
        filename: "JetBrainsMono-Medium.ttf",
        postscript: "JetBrainsMono-Medium",
        weight: fontdb::Weight::MEDIUM,
    },
];

fn matches_bundled_face(
    face: &fontdb::FaceInfo,
    path: &std::path::Path,
    expected: &BundledPreviewFace,
) -> bool {
    face.post_script_name == expected.postscript
        && face.weight == expected.weight
        && face.style == fontdb::Style::Normal
        && matches!(&face.source, fontdb::Source::File(source) | fontdb::Source::SharedFile(source, _) if source == path)
}

fn bundled_preview_id(
    db: &fontdb::Database,
    paths: &InstallPaths,
    name: &str,
) -> Option<fontdb::ID> {
    let expected = BUNDLED_PREVIEW_FACES
        .iter()
        .find(|face| face.label.eq_ignore_ascii_case(name))?;
    let path = paths.config_dir.join("fonts").join(expected.filename);
    crate::atomic::validate_destination_ancestors(&paths.root_dir, &path).ok()?;
    let metadata = crate::atomic::regular_file_metadata(&path).ok()??;
    if metadata.len() >= 8 * 1024 * 1024 {
        return None;
    }
    db.faces()
        .find(|face| matches_bundled_face(face, &path, expected))
        .map(|face| face.id)
}

fn modernz_icon_face(face: &fontdb::FaceInfo) -> bool {
    face.post_script_name.eq_ignore_ascii_case("modernz-icons")
        && face
            .families
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("modernz-icons"))
}

struct App {
    draft: settings::Draft,
    page: Page,
    reveal_section: bool,
    search: String,
    notice: Option<(String, bool)>,
    notice_at: std::time::Instant,
    dialog: Option<Dialog>,
    dialog_error: Option<String>,
    language: Option<LanguageEdit>,
    focus_picker: bool,
    font_input: String,
    font_db: Option<fontdb::Database>,
    path_fonts_checked: bool,
    font_names: Vec<String>,
    preview_font: Option<String>,
    file: Option<(settings::ConfigFile, String)>,
    reveal_file: bool,
    report: Option<check::Report>,
    checking: Option<Receiver<Result<CheckResult, String>>>,
    refresh_pending: bool,
    versions: Option<provision::Versions>,
    player: Option<String>,
    about_icon: Option<egui::TextureHandle>,
    notice_page: usize,
    close_allowed: bool,
    transfer_path: String,
    picked_path: Option<std::path::PathBuf>,
    browse: Option<bool>,
    appearance: egui::ThemePreference,
    show_sources: bool,
    ui_accent: Color32,
}

impl App {
    fn new(draft: settings::Draft, page: Page, ctx: &egui::Context) -> Self {
        let mut app = Self {
            draft,
            page,
            reveal_section: true,
            search: String::new(),
            notice: None,
            notice_at: std::time::Instant::now(),
            dialog: None,
            dialog_error: None,
            language: None,
            focus_picker: false,
            font_input: String::new(),
            font_db: None,
            path_fonts_checked: false,
            font_names: Vec::new(),
            preview_font: None,
            file: None,
            reveal_file: false,
            report: None,
            checking: None,
            refresh_pending: false,
            versions: None,
            player: None,
            about_icon: None,
            notice_page: 0,
            close_allowed: false,
            transfer_path: String::new(),
            picked_path: None,
            browse: None,
            appearance: egui::ThemePreference::System,
            show_sources: false,
            ui_accent: accent(),
        };
        ctx.set_fonts(bundled_fonts(&app.draft.paths));
        ctx.set_theme(egui::ThemePreference::System);
        app.check(false, ctx);
        app
    }

    fn load_fonts(&mut self) {
        if self.font_db.is_some() {
            return;
        }
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        db.load_fonts_dir(self.draft.paths.config_dir.join("fonts"));
        let icons: Vec<_> = db
            .faces()
            .filter(|face| modernz_icon_face(face))
            .map(|face| face.id)
            .collect();
        for id in icons {
            db.remove_face(id);
        }
        let mut names: Vec<String> = db
            .faces()
            .flat_map(|face| face.families.iter().map(|(name, _)| name.clone()))
            .collect();
        names.extend(
            BUNDLED_PREVIEW_FACES
                .iter()
                .filter(|face| bundled_preview_id(&db, &self.draft.paths, face.label).is_some())
                .map(|face| face.label.to_owned()),
        );
        names.sort_unstable_by_key(|name| name.to_lowercase());
        names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        self.font_names = names;
        self.font_db = Some(db);
    }

    fn select_preview_font(&mut self, ctx: &egui::Context, family: &str) -> egui::FontFamily {
        if self.preview_font.as_deref() == Some(family) {
            return egui::FontFamily::Name("subtitle-preview".into());
        }
        self.preview_font = None;
        self.load_fonts();
        let Some(db) = &self.font_db else {
            return egui::FontFamily::Proportional;
        };
        let Some(id) = bundled_preview_id(db, &self.draft.paths, family).or_else(|| {
            db.query(&fontdb::Query {
                families: &[fontdb::Family::Name(family)],
                ..Default::default()
            })
        }) else {
            return egui::FontFamily::Proportional;
        };
        let Some(Some(data)) = db.with_face_data(id, |bytes, index| {
            if bytes.len() > 32 * 1024 * 1024 {
                return None;
            }
            let mut data = egui::FontData::from_owned(bytes.to_vec());
            data.index = index;
            Some(data)
        }) else {
            return egui::FontFamily::Proportional;
        };
        let mut fonts = ctx.fonts(|fonts| fonts.definitions().clone());
        let preview = egui::FontFamily::Name("subtitle-preview".into());
        fonts
            .font_data
            .insert("subtitle-preview".into(), data.into());
        fonts
            .families
            .insert(preview.clone(), vec!["subtitle-preview".into()]);
        ctx.set_fonts(fonts);
        self.preview_font = Some(family.to_owned());
        preview
    }

    fn check(&mut self, remote: bool, ctx: &egui::Context) {
        if self.checking.is_some() {
            return;
        }
        self.refresh_pending = false;
        let paths = self.draft.paths.clone();
        let ctx = ctx.clone();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result = check::report(&paths, remote).map(|report| {
                let versions = provision::Versions::read_receipt(&paths).ok().flatten();
                let player = crate::proc::run_output_timeout_limited(
                    std::process::Command::new(&paths.mpv_bin).arg("--version"),
                    std::time::Duration::from_secs(3),
                    64 * 1024,
                )
                .ok()
                .filter(|out| out.status.success())
                .and_then(|out| String::from_utf8(out.stdout).ok())
                .and_then(|s| {
                    let mut fields = s.lines().next()?.split_whitespace();
                    if fields.next()? != "mpv" {
                        return None;
                    }
                    let version = fields.next()?;
                    (version.len() < 80
                        && version
                            .chars()
                            .all(|ch| ch.is_ascii_alphanumeric() || ".+-_".contains(ch)))
                    .then(|| version.to_owned())
                });
                CheckResult {
                    report,
                    versions,
                    player,
                }
            });
            let _ = sender.send(result);
            ctx.request_repaint();
        });
        self.checking = Some(receiver);
    }

    fn refresh_local(&mut self, ctx: &egui::Context) {
        self.report = None;
        self.versions = None;
        self.player = None;
        // Do not detach a running check. It may be hashing installation files
        // or waiting for mpv --version. Coalesce repeated reloads into one
        // follow-up inspection and ignore the superseded result.
        if self.checking.is_some() {
            self.refresh_pending = true;
        } else {
            self.check(false, ctx);
        }
    }

    fn open_dialog(&mut self, dialog: Dialog) {
        self.dialog = Some(dialog);
        self.dialog_error = None;
    }

    fn result(&mut self, result: Result<(), String>, success: &str) {
        self.notice_at = std::time::Instant::now();
        self.notice = Some(match result {
            Ok(()) => (success.to_owned(), false),
            Err(error) => (error, true),
        });
    }

    fn edit(&mut self, key: &str, value: Option<&str>) {
        match self.draft.edit(key, value) {
            Ok(()) => self.notice = None,
            Err(error) => self.notice = Some((error, true)),
        }
    }

    fn apply(&mut self, ctx: &egui::Context) -> Result<(), String> {
        self.draft.apply()?;
        self.refresh_local(ctx);
        self.result(
            Ok(()),
            "Preferences saved. Reopen the player to apply them.",
        );
        Ok(())
    }

    fn apply_in_dialog(&mut self, ctx: &egui::Context) -> bool {
        match self.apply(ctx) {
            Ok(()) => true,
            Err(error) => {
                self.dialog_error = Some(error);
                false
            }
        }
    }

    fn navigate(&mut self, page: Page) {
        self.page = page;
        self.reveal_section = true;
        self.search.clear();
        self.file = None;
        self.reveal_file = false;
    }

    fn row(
        &mut self,
        ui: &mut egui::Ui,
        desc: &SettingDescriptor,
        trace: &SettingTrace,
        note: Option<&str>,
    ) {
        ui.push_id(desc.key, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let available = ui.available_width();
            let control_width: f32 = match desc.key {
                "hardware.tier" => tier_control_width(ui),
                "audio.alang" | "subtitles.slang" => {
                    language_picker_width(ui, &display(&trace.effective))
                }
                "audio.default_volume" | "subtitles.font_size" | "cache.ram_override_mib" => 74.0,
                "ui.accent_color" => 132.0,
                _ if matches!(desc.accepted_values, "true | false" | "on | off") => 50.0,
                _ => 154.0,
            };
            let control_width = control_width.min(available);
            let help = preference_help(desc);
            let label_width = ui
                .painter()
                .layout_no_wrap(
                    label(desc.key).to_owned(),
                    egui::FontId::proportional(13.5),
                    ui.visuals().text_color(),
                )
                .size()
                .x
                + if help.is_some() { 29.0 } else { 0.0 };
            let gap = 14.0;
            let stacked = available < control_width + gap + label_width.min(230.0);
            let description = |ui: &mut egui::Ui, app: &mut Self| {
                let id = ui
                    .horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        ui.set_min_height(32.0);
                        let id = ui
                            .add(egui::Label::new(RichText::new(label(desc.key)).size(13.5)).wrap())
                            .id;
                        if let Some(help) = help {
                            visual::preference_help(ui, label(desc.key), help);
                        }
                        id
                    })
                    .inner;
                if visible_description(desc.key) {
                    ui.add_space(2.0);
                    ui.add(egui::Label::new(RichText::new(summary(desc)).small().weak()).wrap());
                }
                if let Some(note) = note {
                    ui.add_space(2.0);
                    ui.add(egui::Label::new(RichText::new(note).small().weak()).wrap());
                }
                if pinned(trace) {
                    ui.add_space(2.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Custom").small().weak());
                        if ui.button("Follow default").clicked() {
                            app.edit(desc.key, None);
                        }
                    });
                }
                if app.show_sources {
                    let source = if pinned(trace) {
                        format!(
                            "Source: neon.toml · default {}",
                            display(&trace.release_default)
                        )
                    } else {
                        "Source: release default · follows updates".to_owned()
                    };
                    ui.add(egui::Label::new(RichText::new(source).small().weak()).wrap());
                }
                id
            };
            if stacked {
                let id = description(ui, self);
                ui.allocate_ui_with_layout(
                    egui::vec2(available, 32.0),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| self.control(ui, desc, trace, id),
                );
            } else {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    let width = available - control_width - gap;
                    let id = ui
                        .allocate_ui_with_layout(
                            egui::vec2(width, 32.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_width(width);
                                description(ui, self)
                            },
                        )
                        .inner;
                    ui.allocate_ui_with_layout(
                        egui::vec2(control_width, 32.0),
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| self.control(ui, desc, trace, id),
                    );
                });
            }
        });
    }

    fn control(
        &mut self,
        ui: &mut egui::Ui,
        desc: &SettingDescriptor,
        trace: &SettingTrace,
        label_id: egui::Id,
    ) {
        match serde_json::from_str::<Value>(&trace.effective) {
            Ok(Value::Bool(mut value)) => {
                if switch(ui, &mut value, label(desc.key), label_id)
                    .labelled_by(label_id)
                    .changed()
                {
                    self.edit(desc.key, Some(if value { "true" } else { "false" }));
                }
            }
            Ok(Value::Array(values)) => {
                let codes: Vec<String> = values
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect();
                let summary = setup::language_summary(&codes);
                let width = language_picker_width(ui, &summary).min(ui.available_width());
                let response = ui
                    .add_sized(
                        [width, 30.0],
                        egui::Button::new(&summary)
                            .right_text(RichText::new("›").weak())
                            .truncate(),
                    )
                    .labelled_by(label_id)
                    .on_hover_text(&summary);
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), &summary)
                });
                if response.clicked() {
                    self.language = Some(LanguageEdit {
                        key: desc.key.into(),
                        codes,
                        query: String::new(),
                    });
                    self.focus_picker = true;
                }
            }
            Ok(Value::String(value)) if desc.key == "video.deband_mode" => {
                let mut enabled = value == "on";
                if switch(ui, &mut enabled, label(desc.key), label_id)
                    .labelled_by(label_id)
                    .changed()
                {
                    self.edit(desc.key, Some(if enabled { "\"on\"" } else { "\"off\"" }));
                }
            }
            Ok(Value::String(value))
                if matches!(
                    desc.key,
                    "hardware.tier" | "input.preset" | "updates.channel"
                ) =>
            {
                let inner_width = (ui.available_width() - SEGMENT_FRAME).max(20.0);
                let _frame = egui::Frame::new()
                    .fill(ui.visuals().extreme_bg_color)
                    .stroke(egui::Stroke::new(1.0_f32, line_color(ui)))
                    .corner_radius(5)
                    .inner_margin(2)
                    .show(ui, |ui| {
                        ui.set_width(inner_width);
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = SEGMENT_GAP;
                            ui.spacing_mut().button_padding.x = SEGMENT_PADDING;
                            let options: &[&str] = match desc.key {
                                "hardware.tier" => &["auto", "lite", "balanced", "high"],
                                "input.preset" => &["default", "potplayer"],
                                _ => &["stable", "beta"],
                            };
                            let segment_width = ((ui.available_width()
                                - SEGMENT_GAP * (options.len() - 1) as f32)
                                / options.len() as f32)
                                .floor()
                                .max(20.0);
                            for &option in options {
                                let active = option == value;
                                let text = RichText::new(humanize(option)).color(if active {
                                    ui.visuals().text_color()
                                } else {
                                    ui.visuals().weak_text_color()
                                });
                                let response = ui
                                    .add_sized(
                                        [segment_width, 27.0],
                                        egui::Button::selectable(active, text)
                                            .frame_when_inactive(active)
                                            .min_size(egui::vec2(0.0, 27.0)),
                                    )
                                    .labelled_by(label_id);
                                response.widget_info(|| {
                                    egui::WidgetInfo::selected(
                                        egui::WidgetType::RadioButton,
                                        ui.is_enabled(),
                                        active,
                                        humanize(option),
                                    )
                                });
                                if response.clicked() && !active {
                                    self.edit(
                                        desc.key,
                                        Some(&Value::String(option.into()).to_string()),
                                    );
                                }
                            }
                        });
                    });
                #[cfg(test)]
                if desc.key == "hardware.tier" {
                    ui.ctx().data_mut(|data| {
                        data.insert_temp(
                            egui::Id::new("quality-segment-rect"),
                            _frame.response.rect,
                        );
                    });
                }
            }
            Ok(Value::String(value)) if desc.accepted_values.contains(" | ") => {
                let response = egui::ComboBox::from_id_salt(desc.key)
                    .selected_text(choice_label(&value))
                    .width(150.0)
                    .show_ui(ui, |ui| {
                        for option in desc.accepted_values.split(" | ") {
                            if ui
                                .selectable_label(option == value, choice_label(option))
                                .clicked()
                            {
                                self.edit(
                                    desc.key,
                                    Some(&Value::String(option.into()).to_string()),
                                );
                                ui.close();
                            }
                        }
                    })
                    .response
                    .labelled_by(label_id);
                let popup_id = egui::Popup::default_response_id(&response);
                close_clipped_popup(ui, &response, popup_id);
            }
            Ok(Value::Number(number)) => {
                let Some(mut value) = number.as_u64() else {
                    return;
                };
                let range = match desc.key {
                    "audio.default_volume" => 0..=200,
                    "subtitles.font_size" => 12..=120,
                    _ => 0..=u64::MAX,
                };
                if ui
                    .add_sized([72.0, 29.0], egui::DragValue::new(&mut value).range(range))
                    .labelled_by(label_id)
                    .changed()
                {
                    self.edit(desc.key, Some(&value.to_string()));
                }
            }
            Ok(Value::String(value)) if desc.key == "ui.accent_color" => {
                if let Ok(raw) = u32::from_str_radix(value.trim_start_matches('#'), 16) {
                    let mut color = [(raw >> 16) as u8, (raw >> 8) as u8, raw as u8];
                    // egui's color picker uses the next automatic widget ID.
                    let popup = ui.auto_id_with("popup");
                    let response = ui.color_edit_button_srgb(&mut color).labelled_by(label_id);
                    close_clipped_popup(ui, &response, popup);
                    if response.changed() {
                        let text = Value::String(format!(
                            "#{:02X}{:02X}{:02X}",
                            color[0], color[1], color[2]
                        ))
                        .to_string();
                        self.edit(desc.key, Some(&text));
                    }
                    ui.label(
                        RichText::new(format!("#{:02X}{:02X}{:02X}", color[0], color[1], color[2]))
                            .monospace()
                            .small()
                            .weak(),
                    );
                }
            }
            Ok(Value::String(value)) => {
                let response = ui
                    .add_sized(
                        [150.0, 30.0],
                        egui::Button::new(&value)
                            .right_text(RichText::new("›").weak())
                            .truncate(),
                    )
                    .labelled_by(label_id)
                    .on_hover_text(&value);
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), &value)
                });
                if response.clicked() {
                    self.font_input = value;
                    self.open_dialog(Dialog::Font);
                    self.focus_picker = true;
                }
            }
            _ => {
                ui.label("Unsupported value");
            }
        }
    }

    fn first_section(&mut self, ui: &mut egui::Ui, title: &str) {
        let _row = ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), 30.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.label(
                    RichText::new(title)
                        .font(egui::FontId::new(12.0, heading_family()))
                        .weak(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    self.reload_button(ui);
                });
            },
        );
        #[cfg(test)]
        ui.ctx().data_mut(|data| {
            data.insert_temp(egui::Id::new("first-section-rect"), _row.response.rect);
        });
        ui.add_space(3.0);
    }

    fn main_content(&mut self, ui: &mut egui::Ui) {
        let query = self.search.trim().to_lowercase();
        let searching = !query.is_empty();
        if !searching && self.page == Page::About {
            self.about(ui);
            return;
        }
        if !searching && self.page == Page::Configuration {
            self.first_section(ui, "Configuration folder");
            self.configuration(ui);
            return;
        }
        if searching {
            self.first_section(ui, "Search results");
        } else if self.page == Page::Updates {
            self.first_section(ui, "Installation");
            self.release_card(ui);
        } else if let Some((title, _)) = self.page.groups().first() {
            self.first_section(ui, title);
        }
        let resolved = match self.draft.resolved() {
            Ok(resolved) => resolved,
            Err(e) => {
                ui.label(e);
                return;
            }
        };
        if searching {
            let mut count = 0;
            for page in Page::ALL {
                let keys = SETTINGS_DESCRIPTORS
                    .iter()
                    .filter(|desc| {
                        desc.scope != "device"
                            && Page::for_key(desc.key) == page
                            && matches_search(
                                desc,
                                &query,
                                resolved
                                    .traces
                                    .get(desc.key)
                                    .map(|trace| trace.effective.as_str()),
                            )
                    })
                    .map(|desc| desc.key)
                    .collect::<Vec<_>>();
                if !keys.is_empty() {
                    section(ui, page.name());
                    self.preference_group(ui, &resolved, &keys, &query);
                    count += keys.len();
                }
            }
            let links = [
                (
                    Page::Configuration,
                    "Configuration files",
                    &[
                        "configuration",
                        "mpv.conf",
                        "input.conf",
                        "neon.toml",
                        "user.conf",
                        "user-input.conf",
                        "setting sources",
                        "portable preferences",
                    ][..],
                ),
                (
                    Page::Appearance,
                    "Settings window theme",
                    &["theme", "dark", "light", "appearance"][..],
                ),
                (
                    Page::About,
                    "About Neon",
                    &[
                        "about",
                        "licenses",
                        "credits",
                        "release",
                        "source",
                        "neon",
                        "build information",
                    ][..],
                ),
            ];
            let matched = links.iter().filter(|(_, title, words)| {
                search_terms_match(&format!("{title} {}", words.join(" ")), &query)
            });
            let matched: Vec<_> = matched.collect();
            if !matched.is_empty() {
                section(ui, "Pages");
                settings_surface(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for (page, title, _) in matched {
                            if ui.button(*title).clicked() {
                                self.navigate(*page);
                            }
                            count += 1;
                        }
                    });
                });
            }
            if count == 0 {
                settings_surface(ui, |ui| {
                    ui.add_space(10.0);
                    ui.label(RichText::new("No matching preferences.").strong());
                    ui.label(RichText::new("Try a different search or choose a section.").weak());
                    ui.add_space(10.0);
                });
            }
            return;
        }
        for (index, &(title, keys)) in self.page.groups().iter().enumerate() {
            if index > 0 {
                ui.add_space(8.0);
                hairline(ui);
            }
            if index > 0 || self.page == Page::Updates {
                section(ui, title);
            }
            self.preference_group(ui, &resolved, keys, "");
            if keys == ["hardware.tier"] {
                self.calibration_panel(ui, &resolved);
            }
        }
        if self.page == Page::Appearance {
            ui.add_space(8.0);
            hairline(ui);
            section(ui, "Settings window");
            settings_surface(ui, |ui| {
                ui.add_space(8.0);
                let description = |ui: &mut egui::Ui| {
                    ui.label(RichText::new("Theme").size(14.0));
                    ui.label(RichText::new("This Settings window only.").small().weak());
                };
                let mut control = |ui: &mut egui::Ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let response = egui::ComboBox::from_id_salt("theme")
                            .width(150.0)
                            .selected_text(match self.appearance {
                                egui::ThemePreference::System => "System",
                                egui::ThemePreference::Light => "Light",
                                egui::ThemePreference::Dark => "Dark",
                            })
                            .show_ui(ui, |ui| {
                                for (theme, text) in [
                                    (egui::ThemePreference::System, "System"),
                                    (egui::ThemePreference::Light, "Light"),
                                    (egui::ThemePreference::Dark, "Dark"),
                                ] {
                                    if ui
                                        .selectable_label(self.appearance == theme, text)
                                        .clicked()
                                    {
                                        self.appearance = theme;
                                        ui.ctx().set_theme(theme);
                                        ui.close();
                                    }
                                }
                            })
                            .response;
                        close_clipped_popup(
                            ui,
                            &response,
                            egui::Popup::default_response_id(&response),
                        );
                    });
                };
                if ui.available_width() < 350.0 {
                    description(ui);
                    ui.add_space(5.0);
                    control(ui);
                } else {
                    ui.horizontal(|ui| {
                        ui.vertical(description);
                        control(ui);
                    });
                }
                ui.add_space(8.0);
            });
        } else if self.page == Page::Subtitles {
            section(ui, "Plain-text subtitle preview");
            let family = self.select_preview_font(ui.ctx(), &resolved.effective.subtitles.font);
            egui::Frame::new()
                .fill(Color32::from_rgb(20, 20, 23))
                .stroke(egui::Stroke::new(1.0_f32, line_color(ui)))
                .corner_radius(4)
                .inner_margin(egui::Margin::symmetric(12, 12))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.vertical_centered(|ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new("A little closer to the stars.")
                                    .color(Color32::WHITE)
                                    .font(egui::FontId::new(
                                        (resolved.effective.subtitles.font_size as f32 * 0.56)
                                            .clamp(12.0, 45.0),
                                        family,
                                    )),
                            )
                            .wrap(),
                        );
                    });
                });
            if self.preview_font.is_none() {
                ui.label(
                    RichText::new("Selected font not found; showing a fallback preview.")
                        .small()
                        .weak(),
                );
            }
            ui.label(
                RichText::new("Embedded ASS and image subtitles can use their own styling.")
                    .small()
                    .weak(),
            );
        }
    }

    fn preference_group(
        &mut self,
        ui: &mut egui::Ui,
        resolved: &ResolvedConfig,
        keys: &[&str],
        query: &str,
    ) {
        for key in keys {
            if let Some(desc) = SETTINGS_DESCRIPTORS.iter().find(|d| d.key == *key)
                && let Some(trace) = resolved.traces.get(*key)
            {
                self.row(
                    ui,
                    desc,
                    trace,
                    preference_note(key, &resolved.effective, query),
                );
            }
        }
    }

    fn calibration_panel(&self, ui: &mut egui::Ui, resolved: &ResolvedConfig) {
        let (fill, mark) = if ui.visuals().dark_mode {
            (
                Color32::from_rgb(29, 31, 32),
                Color32::from_rgb(129, 96, 70),
            )
        } else {
            (
                Color32::from_rgb(238, 241, 241),
                Color32::from_rgb(160, 104, 68),
            )
        };
        let mark = if self
            .draft
            .workload()
            .is_none_or(|record| record.matrix_issue.is_some())
        {
            mark
        } else {
            line_color(ui)
        };
        let panel = egui::Frame::new()
            .fill(fill)
            .inner_margin(egui::Margin::symmetric(12, 9))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                self.calibration(ui, resolved);
            });
        ui.painter().vline(
            panel.response.rect.left() + 1.0,
            panel.response.rect.y_range(),
            egui::Stroke::new(2.0_f32, mark),
        );
    }

    fn calibration(&self, ui: &mut egui::Ui, resolved: &ResolvedConfig) {
        ui.add_space(2.0);
        let automatic = resolved.effective.hardware.tier == neon_core::config::TierSetting::Auto;
        let title = if automatic {
            if self.draft.workload().is_some() {
                "Auto uses measured tiers for matching workloads".to_owned()
            } else {
                "Auto uses Lite until matching evidence is available".to_owned()
            }
        } else {
            format!(
                "Fixed quality limit: {}",
                humanize(resolved.effective.effective_tier().as_str())
            )
        };
        ui.label(RichText::new(title).size(12.0).strong());
        if let Some(record) = self.draft.workload() {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!(
                        "Measured: 24 fps {} · 60 fps {}{}",
                        humanize(record.cinema.as_str()),
                        humanize(record.fast.as_str()),
                        if record.fast_qualified == Some(false) {
                            " (not qualified)"
                        } else {
                            ""
                        }
                    ))
                    .small()
                    .weak(),
                );
                ui.label(
                    RichText::new(format!(
                        "{} workload records · peak {}",
                        record.additional.len() + 1,
                        record.maximum_tier().as_str()
                    ))
                    .small()
                    .monospace()
                    .weak(),
                );
            });
            if let Some(issue) = record.matrix_issue.as_deref() {
                ui.label(RichText::new(issue).small());
            }
            if let Some(command) = record.chroma_followup() {
                ui.label(
                    RichText::new("Measure a lighter 720p chroma profile.")
                        .small()
                        .weak(),
                );
                self.calibration_copy(ui, command);
            }
            egui::CollapsingHeader::new("Measured workloads").show(ui, |ui| {
                for measurement in record.measurements() {
                    ui.label(RichText::new(measurement.summary()).small().weak());
                }
                ui.label(
                    RichText::new("For 10-bit SDR, add --bit-depth 10 to a targeted workload.")
                        .small()
                        .weak(),
                );
            });
        } else {
            ui.label(
                RichText::new("No validated workload measurement.")
                    .small()
                    .weak(),
            );
            self.calibration_copy(ui, "neon calibrate");
        }
        ui.add_space(2.0);
    }

    fn calibration_copy(&self, ui: &mut egui::Ui, command: &str) {
        if let Some(copy) = calibration_command(&self.draft.paths.root_dir, command) {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(command).small().monospace().weak())
                    .on_hover_text(&copy);
                if ui
                    .button("Copy command")
                    .on_hover_text("Copy for this installation")
                    .clicked()
                {
                    ui.ctx().copy_text(copy);
                }
            });
        } else {
            ui.label(
                RichText::new("Run calibration with this installation's --dir.")
                    .small()
                    .weak(),
            );
        }
    }

    fn reload_button(&mut self, ui: &mut egui::Ui) {
        if ui
            .button("Reload files")
            .on_hover_text("Reload settings from disk, keeping unsaved changes.")
            .clicked()
        {
            let had_draft = self.draft.dirty();
            let result = self.draft.reload_preserving_changes();
            if result.is_ok() {
                self.file = None;
                self.refresh_local(ui.ctx());
            }
            let message = match (had_draft, self.draft.dirty()) {
                (false, _) => "Settings reloaded.",
                (true, true) => "Settings reloaded. Your draft was kept.",
                (true, false) => "Saved settings already include your draft changes.",
            };
            self.result(result, message);
        }
    }

    fn configuration(&mut self, ui: &mut egui::Ui) {
        use settings::ConfigFile as F;
        let path = self.draft.paths.config_dir.display().to_string();
        if !self.path_fonts_checked {
            self.path_fonts_checked = true;
            let mut fonts = ui.ctx().fonts(|fonts| fonts.definitions().clone());
            if add_path_fonts(&mut fonts, &path) {
                ui.ctx().set_fonts(fonts);
            }
        }
        egui::Frame::new()
            .fill(ui.visuals().faint_bg_color)
            .stroke(egui::Stroke::new(1.0_f32, line_color(ui)))
            .corner_radius(5)
            .inner_margin(egui::Margin::symmetric(9, 6))
            .show(ui, |ui| {
                let available = ui.available_width();
                ui.horizontal_wrapped(|ui| {
                    let width = if available < 380.0 {
                        available
                    } else {
                        available - 190.0
                    };
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, 27.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_width(width);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&path)
                                        .font(egui::FontId::new(11.0, path_family())),
                                )
                                .truncate(),
                            )
                            .on_hover_text(
                                RichText::new(&path).font(egui::FontId::new(11.0, path_family())),
                            );
                        },
                    );
                    if ui.button("Copy path").clicked() {
                        ui.ctx().copy_text(path.clone());
                    }
                    if ui.button("Open folder").clicked() {
                        let result = open_folder(&self.draft.paths.config_dir);
                        self.result(result, "Configuration folder opened.");
                    }
                });
            });
        for (title, files) in [
            (
                "Your files",
                &[
                    (
                        F::Neon,
                        "Your portable Neon preferences and explicit settings.",
                    ),
                    (F::User, "Personal mpv options, preserved across updates."),
                    (
                        F::UserInput,
                        "Personal keyboard and mouse bindings, preserved across updates.",
                    ),
                ][..],
            ),
            (
                "Managed by Neon",
                &[
                    (F::Mpv, "The complete mpv configuration compiled by Neon."),
                    (F::Input, "Neon's generated keyboard and mouse bindings."),
                ][..],
            ),
        ] {
            section(ui, title);
            settings_surface(ui, |ui| {
                for (index, &(file, detail)) in files.iter().enumerate() {
                    if index != 0 {
                        hairline(ui);
                    }
                    self.config_row(ui, file, detail);
                }
            });
        }
        ui.add_space(6.0);
        ui.label(RichText::new("For permanent mpv tweaks, use user.conf. Personal options may be superseded by profiles, launch arguments or session changes. Generated files are rebuilt from preferences; direct edits are preserved as backups before rebuilding.").small().weak());
        let mut close_view = false;
        if let Some((file, content)) = &mut self.file {
            if std::mem::take(&mut self.reveal_file) {
                ui.scroll_to_cursor(Some(egui::Align::TOP));
            }
            section(ui, "File contents");
            ui.horizontal(|ui| {
                ui.label(RichText::new(file.filename()).monospace().strong());
                if ui.button("Copy").clicked() {
                    ui.ctx().copy_text(content.clone());
                }
                if ui.button("Close view").clicked() {
                    close_view = true;
                }
            });
            ui.add(
                egui::TextEdit::multiline(&mut content.as_str())
                    .code_editor()
                    .desired_width(f32::INFINITY)
                    .desired_rows(14),
            );
        }
        if close_view {
            self.file = None;
        }
        section(ui, "Preferences");
        settings_surface(ui, |ui| {
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                let width = ui.available_width();
                let text_width = if width < 350.0 { width } else { width - 128.0 };
                ui.allocate_ui_with_layout(
                    egui::vec2(text_width, 32.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(text_width);
                        ui.label(RichText::new("Setting sources").size(14.0));
                        ui.label(
                            RichText::new("Show which values follow release defaults.")
                                .small()
                                .weak(),
                        );
                    },
                );
                if ui
                    .button(if self.show_sources {
                        "Hide sources"
                    } else {
                        "Show sources"
                    })
                    .clicked()
                {
                    self.show_sources = !self.show_sources;
                }
            });
            ui.add_space(8.0);
            hairline(ui);
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                if ui.button("Review previous preferences").clicked() {
                    let result = self.draft.undo();
                    let loaded = result.is_ok();
                    self.result(result, "Previous preferences loaded into the draft.");
                    if loaded && self.draft.dirty() {
                        self.open_dialog(Dialog::Review);
                    }
                }
                if ui.button("Import preferences").clicked() {
                    self.transfer_path.clear();
                    self.picked_path = None;
                    self.open_dialog(Dialog::Transfer { import: true });
                }
                if ui.button("Export preferences").clicked() {
                    self.transfer_path.clear();
                    self.picked_path = None;
                    self.open_dialog(Dialog::Transfer { import: false });
                }
            });
            ui.add_space(8.0);
        });
    }

    fn config_row(&mut self, ui: &mut egui::Ui, file: settings::ConfigFile, detail: &str) {
        ui.push_id(file.filename(), |ui| {
            ui.add_space(8.0);
            let available = ui.available_width();
            let stacked = available < 380.0;
            let description = |ui: &mut egui::Ui, width: f32| {
                ui.allocate_ui_with_layout(
                    egui::vec2(width, 32.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(width);
                        ui.label(RichText::new(file.filename()).monospace().strong());
                        ui.add(egui::Label::new(RichText::new(detail).small().weak()).wrap());
                    },
                );
            };
            if stacked {
                description(ui, available);
                ui.add_space(4.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    self.config_actions(ui, file);
                });
            } else {
                ui.horizontal(|ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(18.0, 32.0), egui::Sense::hover());
                    if matches!(file, settings::ConfigFile::Neon) {
                        nav_icon(
                            ui,
                            Page::Configuration,
                            rect.center(),
                            ui.visuals().weak_text_color(),
                        );
                    } else {
                        let center = rect.center();
                        let stroke = egui::Stroke::new(1.2_f32, ui.visuals().weak_text_color());
                        let points = [
                            (-5.0, -7.0),
                            (2.0, -7.0),
                            (5.0, -4.0),
                            (5.0, 7.0),
                            (-5.0, 7.0),
                            (-5.0, -7.0),
                        ];
                        ui.painter().add(egui::Shape::line(
                            points
                                .iter()
                                .map(|&(x, y)| center + egui::vec2(x, y))
                                .collect(),
                            stroke,
                        ));
                        for y in [0.0, 3.0] {
                            ui.painter().line_segment(
                                [center + egui::vec2(-2.5, y), center + egui::vec2(2.5, y)],
                                stroke,
                            );
                        }
                    }
                    description(ui, available - 170.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        self.config_actions(ui, file);
                    });
                });
            }
            ui.add_space(8.0);
        });
    }

    fn config_actions(&mut self, ui: &mut egui::Ui, file: settings::ConfigFile) {
        if ui
            .button(if file.generated() { "Edit" } else { "Open" })
            .clicked()
        {
            if file.generated() {
                self.open_dialog(Dialog::Generated(file));
            } else {
                self.edit_file(file);
            }
        }
        if ui.button("View").clicked() {
            match self.draft.view_file(file) {
                Ok(content) => {
                    self.file = Some((file, content));
                    self.reveal_file = true;
                    self.notice = None;
                }
                Err(e) => {
                    self.file = None;
                    self.reveal_file = false;
                    self.notice = Some((e, true));
                }
            }
        }
    }

    fn edit_file(&mut self, file: settings::ConfigFile) {
        let result = settings::file_action(
            &self.draft.paths,
            &settings::Action::Edit { file, yes: true },
        )
        .ok_or("Unsupported file".to_owned())
        .and_then(|r| r.map(|_| ()));
        self.result(
            result,
            "Editor opened. Reload files to review external changes.",
        );
    }

    fn release_card(&mut self, ui: &mut egui::Ui) {
        settings_surface(ui, |ui| {
            ui.add_space(8.0);
            let width = ui.available_width();
            if width < 410.0 {
                self.release_status(ui);
                ui.add_space(5.0);
                self.release_action(ui);
            } else {
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(width - 156.0, 32.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(width - 156.0);
                            self.release_status(ui);
                        },
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        self.release_action(ui);
                    });
                });
            }
            ui.add_space(8.0);
        });
    }

    fn release_status(&self, ui: &mut egui::Ui) {
        if let Some(report) = &self.report {
            let attention = matches!(
                report.status,
                check::State::LocalAttention
                    | check::State::RepairNeeded
                    | check::State::ConfigDrift
                    | check::State::ReleaseChecksumMismatch
                    | check::State::UnverifiedBuild
            );
            let color = if attention {
                ui.visuals().warn_fg_color
            } else {
                ui.visuals().text_color()
            };
            ui.label(RichText::new(report.title()).size(13.0).color(color));
            if report.status == check::State::LocalVerified {
                ui.label(RichText::new("Online version not checked.").small().weak());
            }
            if let Some(tag) = &report.available
                && report.installed.as_deref() != Some(tag.as_str())
            {
                ui.label(RichText::new(format!("Available: {tag}")).small().weak());
            }
            if !report.managed_files_verified {
                ui.label(
                    RichText::new("Managed files need attention. Run neon doctor.")
                        .small()
                        .weak(),
                );
            }
            if !report.runtime_alternates.is_empty() {
                ui.label(
                    RichText::new("Verified alternate runtime. See neon doctor for details.")
                        .small()
                        .weak(),
                );
            }
            if !report.configuration_matches {
                ui.label(
                    RichText::new("Generated configuration is out of sync. Run neon apply.")
                        .small()
                        .weak(),
                );
            }
            if let Some(error) = &report.remote_error {
                ui.label(RichText::new(error).small().weak());
            }
        } else {
            ui.label(
                RichText::new(if self.checking.is_some() {
                    "Checking installation…"
                } else {
                    "Installed release not yet checked."
                })
                .small()
                .weak(),
            );
        }
    }

    fn release_action(&mut self, ui: &mut egui::Ui) {
        if ui
            .add_enabled(
                self.checking.is_none(),
                egui::Button::new(if self.checking.is_some() {
                    "Checking…"
                } else {
                    "Check for updates"
                }),
            )
            .clicked()
        {
            self.check(true, ui.ctx());
        }
    }

    fn about(&mut self, ui: &mut egui::Ui) {
        self.about_body(ui);
    }

    fn about_body(&mut self, ui: &mut egui::Ui) {
        ui.add_space(10.0);
        let icon = self
            .about_icon
            .get_or_insert_with(|| visual::about_icon(ui.ctx()));
        let icon_size = if ui.available_width() < 380.0 {
            64.0
        } else {
            82.0
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 18.0;
            ui.add(
                egui::Image::new((icon.id(), egui::vec2(icon_size, icon_size)))
                    .alt_text("mpv playback engine"),
            );
            ui.vertical(|ui| {
                ui.label(RichText::new("Neon").font(egui::FontId::new(
                    if icon_size < 80.0 { 39.0 } else { 47.0 },
                    heading_family(),
                )));
                ui.horizontal_wrapped(|ui| {
                    let version = self.report.as_ref().and_then(|r| r.installed.as_deref());
                    ui.label(
                        RichText::new(version.unwrap_or(crate::BUILD_TAG))
                            .size(12.0)
                            .weak(),
                    );
                    if let Some(report) = &self.report {
                        ui.label(RichText::new("·").weak());
                        ui.label(
                            RichText::new(format!("{} channel", humanize(report.channel)))
                                .small()
                                .weak(),
                        );
                    }
                });
            });
        });
        ui.add_space(13.0);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(108.0, 12.0), egui::Sense::hover());
        let y = rect.center().y;
        ui.painter().line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            egui::Stroke::new(1.0_f32, line_color(ui)),
        );
        ui.painter().line_segment(
            [
                egui::pos2(rect.left(), y),
                egui::pos2(rect.left() + 70.0, y),
            ],
            egui::Stroke::new(1.0_f32, accent()),
        );
        ui.painter().rect_filled(
            egui::Rect::from_center_size(egui::pos2(rect.left() + 70.0, y), egui::vec2(2.0, 11.0)),
            1.0,
            accent(),
        );
        ui.add_space(9.0);
        ui.label(RichText::new("mpv, made personal.").size(15.0));
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("An open-source project by").small().weak());
            ui.hyperlink_to("EithonX", "https://github.com/EithonX");
        });
        ui.add_space(16.0);
        let release_url = self
            .report
            .as_ref()
            .and_then(|r| r.installed.as_deref())
            .map_or_else(
                || "https://github.com/EithonX/mpv-neon/releases".into(),
                |tag| format!("https://github.com/EithonX/mpv-neon/releases/tag/{tag}"),
            );
        section(ui, "Project");
        let links = [
            ("Source code", "https://github.com/EithonX/mpv-neon"),
            ("Release notes", &release_url),
            (
                "User guide",
                "https://github.com/EithonX/mpv-neon/blob/main/docs/guide.md",
            ),
            (
                "Report an issue",
                "https://github.com/EithonX/mpv-neon/issues",
            ),
            (
                "GPL-3.0-only license",
                "https://github.com/EithonX/mpv-neon/blob/main/LICENSE",
            ),
        ];
        settings_surface(ui, |ui| {
            if ui.available_width() < 380.0 {
                for (title, url) in links {
                    about_link(ui, title, url);
                }
            } else {
                for pair in links.chunks(2) {
                    ui.columns(2, |columns| {
                        for (column, &(title, url)) in columns.iter_mut().zip(pair) {
                            about_link(column, title, url);
                        }
                    });
                }
            }
        });
        ui.add_space(8.0);
        section(ui, "Installation");
        self.release_card(ui);
        ui.add_space(6.0);
        ui.collapsing("Build information", |ui| {
            let info = format!(
                "Manager {}\nmpv {}\n{} / {}\nRelease: {}\nChannel: {}\nManaged files: {}\nBuild receipt: {}",
                crate::BUILD_TAG,
                self.player.as_deref().unwrap_or("not detected"),
                std::env::consts::OS,
                std::env::consts::ARCH,
                self.report
                    .as_ref()
                    .and_then(|r| r.installed.as_deref())
                    .unwrap_or("unknown"),
                self.report.as_ref().map_or("unknown", |r| r.channel),
                self.report.as_ref().map_or("not checked", |r| if r.managed_files_verified { "verified" } else { "needs attention" }),
                self.report.as_ref().and_then(|r| r.installed_checksum.as_deref()).unwrap_or("not available"),
            );
            ui.label(RichText::new(&info).monospace());
            if ui.button("Copy build information").clicked() {
                ui.ctx().copy_text(info);
            }
        });
        ui.collapsing("Components and credits", |ui| {
            ui.hyperlink_to("mpv media player", "https://mpv.io");
            ui.hyperlink_to("egui / eframe", "https://github.com/emilk/egui");
            ui.hyperlink_to("FFmpeg", "https://ffmpeg.org");
            ui.hyperlink_to("yt-dlp", "https://github.com/yt-dlp/yt-dlp");
            ui.hyperlink_to("Deno", "https://deno.com");
            if let Ok(manifest) =
                neon_core::manifest::Manifest::from_json_str(provision::EMBEDDED_MANIFEST)
            {
                let mut groups = std::collections::BTreeMap::<(_, _), (usize, usize)>::new();
                for asset in manifest.assets {
                    let expected = format!("{}:{:?}", asset.sha256, asset.archive_member);
                    let record = self
                        .versions
                        .as_ref()
                        .and_then(|receipt| receipt.source(&asset.dest));
                    let counts = groups.entry((asset.repo, asset.version)).or_default();
                    counts.0 += 1;
                    if record == Some(expected.as_str()) {
                        counts.1 += 1;
                    }
                }
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Release assets and installed receipt coverage")
                        .small()
                        .weak(),
                );
                for ((repo, version), (total, installed)) in groups {
                    ui.horizontal_wrapped(|ui| {
                        ui.hyperlink_to(&repo, format!("https://github.com/{repo}"));
                        ui.label(
                            RichText::new(format!("{version} · {installed}/{total} recorded"))
                                .small()
                                .weak(),
                        );
                    });
                }
                if let Some(binaries) = manifest.upstream_binaries
                    && cfg!(windows)
                {
                    ui.label(
                        RichText::new("Recorded Windows runtime builds")
                            .small()
                            .weak(),
                    );
                    for name in ["mpv.exe", "ffmpeg.exe", "yt-dlp.exe", "deno.exe"] {
                        let source = self.versions.as_ref().and_then(|r| r.source(name));
                        let version = [false, true]
                            .into_iter()
                            .flat_map(|avx2| binaries.windows_pins(name, avx2))
                            .find(|pin| {
                                source == Some(format!("{}#{}", pin.url, pin.sha256).as_str())
                            })
                            .map_or("not identified", |pin| pin.version.as_str());
                        ui.label(format!("{name} · {version}"));
                    }
                }
            }
            if ui.button("Rust dependency notices").clicked() {
                self.notice_page = 0;
                self.open_dialog(Dialog::Notices);
            }
        });
        ui.add_space(9.0);
        ui.label(
            RichText::new("Local-first. No account, background daemon or analytics.")
                .small()
                .weak(),
        );
    }

    fn language_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut edit) = self.language.take() else {
            return;
        };
        let mut keep = true;
        let mut apply = false;
        let modal = egui::Modal::new(egui::Id::new("language_edit"))
            .frame(dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width(380.0_f32.min(ctx.content_rect().width() - 48.0));
                ui.heading(label(&edit.key));
                ui.label(
                    RichText::new(if edit.codes.len() >= 12 {
                        "12 languages maximum. Remove one to add another."
                    } else {
                        "First available language wins. Leave empty to let mpv choose."
                    })
                    .small()
                    .weak(),
                );
                let mut remove = None;
                let mut swap = None;
                let reveal = ctx.data_mut(|data| {
                    data.remove_temp::<(String, bool)>(egui::Id::new("reveal-moved-language"))
                });
                let list_budget = ((ctx.content_rect().height() - 230.0) * 0.5).clamp(50.0, 155.0);
                // Start with complete standard-height rows. Longer wrapped names
                // and user scrolling may naturally clip the scrolling content.
                let gap = ui.spacing().item_spacing.y;
                let stride = ui.spacing().interact_size.y + gap;
                let rows = ((list_budget + gap) / stride).floor().max(1.0);
                let list_height = rows * stride - gap;
                ui.label(
                    RichText::new(format!("Preferred order · {}/12", edit.codes.len()))
                        .strong()
                        .small(),
                );
                if edit.codes.is_empty() {
                    ui.label(
                        RichText::new("Let mpv choose automatically.")
                            .small()
                            .weak(),
                    );
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("selected_languages")
                        .max_height(list_height)
                        .show(ui, |ui| {
                            #[cfg(test)]
                            ui.ctx().data_mut(|data| {
                                data.insert_temp(
                                    egui::Id::new("selected-language-clip"),
                                    ui.clip_rect(),
                                );
                            });
                            ui.set_min_width(ui.available_width());
                            for (index, code) in edit.codes.iter().enumerate() {
                                let occurrence = edit.codes[..index]
                                    .iter()
                                    .filter(|other| *other == code)
                                    .count();
                                let moving = reveal.as_ref().filter(|(moved, _)| moved == code);
                                ui.push_id((code, occurrence), |ui| {
                                    let row = ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        let available = ui.available_width() - 8.0;
                                        let title = format!(
                                            "{}. {} ({code})",
                                            index + 1,
                                            setup::language_name(code)
                                        );
                                        let label_width = (available - 172.0).max(70.0);
                                        ui.allocate_ui_with_layout(
                                            egui::vec2(label_width, 29.0),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.set_width(label_width);
                                                ui.add(egui::Label::new(&title).wrap())
                                                    .on_hover_text(title);
                                            },
                                        );
                                        let up = reveal_focus(
                                            ui.add_enabled(
                                                index > 0,
                                                egui::Button::new("Up")
                                                    .min_size(egui::vec2(44.0, 29.0)),
                                            ),
                                        )
                                        .on_hover_text(format!("Move {code} up"));
                                        if moving.is_some_and(|(_, up)| *up) && up.enabled() {
                                            up.request_focus();
                                        }
                                        if up.clicked() {
                                            swap = Some((index, index - 1));
                                        }
                                        let down = reveal_focus(
                                            ui.add_enabled(
                                                index + 1 < edit.codes.len(),
                                                egui::Button::new("Down")
                                                    .min_size(egui::vec2(54.0, 29.0)),
                                            ),
                                        )
                                        .on_hover_text(format!("Move {code} down"));
                                        if moving.is_some_and(|(_, up)| !*up) && down.enabled() {
                                            down.request_focus();
                                        }
                                        if down.clicked() {
                                            swap = Some((index, index + 1));
                                        }
                                        if reveal_focus(
                                            ui.add_sized([60.0, 29.0], egui::Button::new("Remove")),
                                        )
                                        .on_hover_text(format!("Remove {code}"))
                                        .clicked()
                                        {
                                            remove = Some(index);
                                        }
                                    });
                                    if moving.is_some() {
                                        row.response.scroll_to_me(None);
                                    }
                                });
                            }
                        });
                }
                if let Some(index) = remove {
                    edit.codes.remove(index);
                }
                if let Some((a, b)) = swap {
                    ctx.data_mut(|data| {
                        data.insert_temp(
                            egui::Id::new("reveal-moved-language"),
                            (edit.codes[a].clone(), b < a),
                        )
                    });
                    edit.codes.swap(a, b);
                    ctx.request_repaint();
                }
                hairline(ui);
                ui.label(RichText::new("Add languages").strong().small());
                let search_field = ui.add_sized(
                    [ui.available_width(), 29.0],
                    egui::TextEdit::singleline(&mut edit.query)
                        .hint_text("Search languages or ISO code")
                        .desired_width(f32::INFINITY)
                        .vertical_align(egui::Align::Center),
                );
                if self.focus_picker {
                    search_field.request_focus();
                    self.focus_picker = false;
                }
                let search = edit.query.trim().to_ascii_lowercase();
                let mut added = None;
                let mut results = egui::ScrollArea::vertical()
                    .id_salt("available_languages")
                    .auto_shrink([false, false])
                    .max_height(list_height);
                if search_field.changed() || search_field.gained_focus() && edit.query.is_empty() {
                    results = results.vertical_scroll_offset(0.0);
                }
                results.show(ui, |ui| {
                    let width = (ui.available_width() - 8.0).max(40.0);
                    let mut count = 0;
                    for (code, name) in setup::LANGUAGES {
                        if !edit.codes.iter().any(|s| s == code)
                            && (name.to_ascii_lowercase().contains(&search)
                                || code.contains(&search))
                        {
                            count += 1;
                            if reveal_focus(
                                ui.add_enabled(
                                    edit.codes.len() < 12,
                                    egui::Button::new(format!("{name} ({code})"))
                                        .min_size(egui::vec2(width, 29.0))
                                        .wrap(),
                                ),
                            )
                            .clicked()
                            {
                                added = Some((*code).to_owned());
                            }
                        }
                    }
                    if setup::valid_code(&search)
                        && !edit.codes.contains(&search)
                        && !setup::LANGUAGES.iter().any(|(c, _)| *c == search)
                    {
                        count += 1;
                        if reveal_focus(
                            ui.add_enabled(
                                edit.codes.len() < 12,
                                egui::Button::new(format!("Add code: {search}"))
                                    .min_size(egui::vec2(width, 29.0)),
                            ),
                        )
                        .clicked()
                        {
                            added = Some(search.clone());
                        }
                    }
                    if count == 0 {
                        ui.label(RichText::new("No matching languages.").small().weak());
                    }
                });
                if let Some(code) = added {
                    edit.codes.push(code);
                    edit.query.clear();
                    self.focus_picker = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(primary(ui, "Use languages")).clicked() {
                        apply = true;
                        keep = false;
                    }
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                });
            });
        if modal.should_close() {
            keep = false;
        }
        if apply {
            if let Ok(text) = serde_json::to_string(&edit.codes) {
                self.edit(&edit.key, Some(&text));
            }
        } else if keep {
            self.language = Some(edit);
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.dialog.take() else {
            return;
        };
        let mut keep = true;
        let response = egui::Modal::new(egui::Id::new("settings_review")).frame(dialog_frame(ctx)).show(ctx, |ui| {
            ui.set_width(395.0_f32.min(ctx.content_rect().width() - 48.0));
            match dialog {
                Dialog::Review => {
                    ui.heading("Review preferences");
                    ui.add_space(8.0);
                    egui::ScrollArea::vertical().max_height((ctx.content_rect().height() - 185.0).clamp(100.0, 280.0)).show(ui, |ui| {
                        match self.draft.changes() {
                            Ok(changes) => {
                                if changes.is_empty() { ui.label("No effective preference changes; only the source document differs."); }
                                for change in changes {
                                    ui.label(RichText::new(label(&change.from.key)).strong());
                                    ui.label(format!("{} ({}) → {} ({})",
                                        display(&change.from.effective), if pinned(&change.from) { "custom" } else { "default" },
                                        display(&change.to.effective), if pinned(&change.to) { "custom" } else { "default" }));
                                }
                            }
                            Err(e) => { ui.label(e); }
                        }
                    });
                    ui.add_space(8.0);
                    hairline(ui);
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center),|ui| {
                            if ui.add(primary(ui, "Apply")).clicked() && self.apply_in_dialog(ctx) { keep = false; }
                            if ui.button("Keep editing").clicked() { keep = false; }
                        });
                    });
                }
                Dialog::Close | Dialog::Discard => {
                    let close = matches!(dialog, Dialog::Close);
                    ui.heading(if close { "Unsaved preferences" } else { "Discard your draft?" });
                    ui.label("This draft has not been saved.");
                    if close { ui.label("Saved changes take effect when you reopen the player."); }
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Keep editing").clicked() { keep = false; }
                        if ui.button(if close { "Discard and close" } else { "Discard" }).clicked() {
                            self.draft.discard();
                            keep = false;
                            if close { self.close_allowed = true; ctx.send_viewport_cmd(egui::ViewportCommand::Close); }
                        }
                        if close && ui.add(primary(ui, "Save and close")).clicked() && self.apply_in_dialog(ctx) {
                            keep = false;
                            self.close_allowed = true;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                }
                Dialog::Font => {
                    ui.heading("Subtitle fallback font");
                    ui.label("Enter an installed font family. Embedded ASS and bitmap subtitles can override it.");
                    self.load_fonts();
                    let search_field = ui.add_sized([ui.available_width(), 29.0], egui::TextEdit::singleline(&mut self.font_input)
                        .hint_text("Search or enter a font family")
                        .desired_width(f32::INFINITY)
                        .vertical_align(egui::Align::Center)
                        .margin(egui::Margin { left: 4, right: 4, top: 1, bottom: 3 }));
                    #[cfg(test)]
                    ctx.data_mut(|data| {
                        data.insert_temp(egui::Id::new("modal-input"), search_field.rect);
                        data.insert_temp(egui::Id::new("modal-input-id"), search_field.id);
                    });
                    if self.focus_picker {
                        search_field.request_focus();
                        if let Some(mut state) = egui::TextEdit::load_state(ctx, search_field.id) {
                            let end = self.font_input.chars().count();
                            state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                                egui::text::CCursor::new(0),
                                egui::text::CCursor::new(end),
                            )));
                            state.store(ctx, search_field.id);
                        }
                        self.focus_picker = false;
                    }
                    let query = self.font_input.to_lowercase();
                    let mut results = egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .max_height((ctx.content_rect().height() - 195.0).clamp(60.0, 190.0));
                    if search_field.changed() {
                        self.dialog_error = None;
                        results = results.vertical_scroll_offset(0.0);
                    }
                    results.show(ui, |ui| {
                            let mut count = 0;
                            for font in &self.font_names {
                                if font.to_lowercase().contains(&query) {
                                    count += 1;
                                    if reveal_focus(ui.selectable_label(*font == self.font_input, font)).clicked() {
                                        self.font_input.clone_from(font);
                                        self.dialog_error = None;
                                    }
                                }
                            }
                            if count == 0 {
                                ui.label(RichText::new("No installed font matches. You can still use this family name.").small().weak());
                            }
                        });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(primary(ui, "Use font")).clicked() {
                            let value = Value::String(self.font_input.trim().to_owned()).to_string();
                            match self.draft.edit("subtitles.font", Some(&value)) {
                                Ok(()) => { self.notice = None; keep = false; }
                                Err(e) => self.dialog_error = Some(e),
                            }
                        }
                        if ui.button("Cancel").clicked() { keep = false; }
                    });
                }
                Dialog::Notices => {
                    ui.heading("Third-party notices");
                    ui.label(RichText::new("Locked dependency inventory and license texts for supported builds.").small().weak());
                    let count = NOTICES.lines().count().div_ceil(90);
                    let text = NOTICES.lines().skip(self.notice_page * 90).take(90).collect::<Vec<_>>().join("\n");
                    egui::ScrollArea::vertical().id_salt(("notices", self.notice_page)).max_height(220.0).show(ui, |ui| {
                        ui.add(egui::TextEdit::multiline(&mut text.as_str()).code_editor().desired_width(f32::INFINITY));
                    });
                    ui.horizontal_wrapped(|ui| {
                        if ui.add_enabled(self.notice_page > 0, egui::Button::new("Previous")).clicked() {
                            self.notice_page -= 1;
                        }
                        ui.label(format!("{} of {count}",self.notice_page + 1));
                        if ui.add_enabled(self.notice_page + 1 < count, egui::Button::new("Next")).clicked() {
                            self.notice_page += 1;
                        }
                        if ui.button("Copy all").clicked() { ctx.copy_text(NOTICES.to_owned()); }
                        if ui.button("Close").clicked() { keep = false; }
                    });
                }
                Dialog::Transfer { import } => {
                    ui.heading(if import { "Import preferences" } else { "Export preferences" });
                    ui.label(if import {
                        "Load a portable TOML file into your draft. Review every change before saving. Device calibration and personal mpv files are not imported."
                    } else {
                        "Save your current draft, including explicit pins, as a portable TOML file. Existing files are never overwritten."
                    });
                    if import && self.draft.dirty() {
                        ui.label(RichText::new("Import replaces your unsaved draft.").color(ui.visuals().warn_fg_color));
                    }
                    ui.horizontal(|ui| {
                        let response = ui.add_sized([(ui.available_width() - 90.0).max(100.0), 30.0],
                            egui::TextEdit::singleline(&mut self.transfer_path)
                                .hint_text("Path to preferences.toml")
                                .vertical_align(egui::Align::Center)
                                .margin(egui::Margin { left: 4, right: 4, top: 1, bottom: 3 }));
                        #[cfg(test)]
                        ctx.data_mut(|data| {
                            data.insert_temp(egui::Id::new("modal-input"), response.rect);
                            data.insert_temp(egui::Id::new("modal-input-id"), response.id);
                        });
                        if response.changed() {
                            self.picked_path = None;
                            self.dialog_error = None;
                        }
                        if ui.button("Browse").clicked() { self.browse = Some(import); }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let action = match (import, self.draft.dirty()) {
                            (true, true) => "Replace draft",
                            (true, false) => "Load draft",
                            (false, _) => "Export",
                        };
                        if ui.add_enabled(!self.transfer_path.trim().is_empty(), primary(ui, action)).clicked() {
                            let path = self.picked_path.clone().unwrap_or_else(|| std::path::PathBuf::from(self.transfer_path.trim()));
                            let result = if import { self.draft.import(&path) } else { self.draft.export(&path) };
                            if result.is_ok() {
                                keep = false;
                                self.notice = None;
                                if import {
                                    if self.draft.dirty() { self.open_dialog(Dialog::Review); }
                                    else { self.result(Ok(()), "Imported preferences already match saved settings."); }
                                } else {
                                    self.result(Ok(()), "Portable preferences exported.");
                                }
                            } else if let Err(error) = result {
                                self.dialog_error = Some(error);
                            }
                        }
                        if ui.button("Cancel").clicked() { keep = false; }
                    });
                }
                Dialog::Generated(file) => {
                    ui.heading("Edit generated configuration?");
                    ui.label(format!("{} is regenerated by Neon. Use personal override files for durable edits. A changed generated file is backed up when rebuilt.", file.filename()));
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Cancel").clicked() { keep = false; }
                        if ui.button("Edit personal override").clicked() {
                            self.edit_file(if matches!(file, settings::ConfigFile::Mpv) { settings::ConfigFile::User } else { settings::ConfigFile::UserInput });
                            keep = false;
                        }
                        if ui.button("Edit generated anyway").clicked() {
                            self.edit_file(file);
                            keep = false;
                        }
                    });
                }
            }
            if let Some(error) = &self.dialog_error {
                ui.separator();
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color).small());
            }
        });
        if response.should_close() {
            keep = false;
        }
        if keep {
            self.dialog = Some(dialog);
        } else if self.dialog.is_none() {
            self.dialog_error = None;
        }
    }
}

impl App {
    fn search_box(
        &mut self,
        ui: &mut egui::Ui,
        show_shortcut: bool,
        field_focus: &mut Option<egui::Id>,
    ) {
        let context = ui.ctx().clone();
        let ctx = &context;
        let search_frame = egui::Frame::new()
            .fill(ui.visuals().extreme_bg_color)
            .stroke(egui::Stroke::new(1.0_f32, line_color(ui)))
            .corner_radius(5)
            .inner_margin(egui::Margin::symmetric(8, 3))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(14.0, 26.0), egui::Sense::hover());
                    search_icon(ui, rect.center());
                    let shortcut = if show_shortcut && self.search.is_empty() {
                        if cfg!(target_os = "macos") {
                            "⌘K"
                        } else {
                            "Ctrl K"
                        }
                    } else {
                        ""
                    };
                    let clear_visible = !self.search.is_empty();
                    let shortcut_width = if clear_visible {
                        22.0 + ui.spacing().item_spacing.x
                    } else if shortcut.is_empty() {
                        0.0
                    } else {
                        36.0 + ui.spacing().item_spacing.x
                    };
                    let search_help = if self.search.is_empty() {
                        if cfg!(target_os = "macos") {
                            "Search settings · ⌘K".to_owned()
                        } else {
                            "Search settings · Ctrl+K".to_owned()
                        }
                    } else {
                        self.search.clone()
                    };
                    let search = ui
                        .add_sized(
                            [(ui.available_width() - shortcut_width).max(32.0), 26.0],
                            egui::TextEdit::singleline(&mut self.search)
                                .id(egui::Id::new("settings-search"))
                                .frame(false)
                                .font(egui::FontId::proportional(12.0))
                                .vertical_align(egui::Align::Center)
                                // Keep the same hit area while centering
                                // the text's optical ink, not its ascender box.
                                .margin(egui::Margin {
                                    left: 4,
                                    right: 4,
                                    top: 1,
                                    bottom: 3,
                                })
                                .hint_text(RichText::new("Search settings").weak()),
                        )
                        .on_hover_text(search_help);
                    #[cfg(test)]
                    ui.ctx().data_mut(|data| {
                        data.insert_temp(egui::Id::new("settings-search-field"), search.rect);
                        data.insert_temp(egui::Id::new("settings-search-id"), search.id);
                        data.insert_temp(egui::Id::new("settings-search-icon"), rect);
                    });
                    let mut clear_rect = None;
                    let mut cleared = false;
                    if clear_visible {
                        let response = visual::clear_search_button(ui);
                        clear_rect = Some(response.rect);
                        if response.clicked() {
                            self.search.clear();
                            cleared = true;
                        }
                    } else if !shortcut.is_empty() {
                        ui.label(RichText::new(shortcut).monospace().size(9.5).weak());
                    }
                    if self.dialog.is_none()
                        && self.language.is_none()
                        && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::K))
                    {
                        search.request_focus();
                    }
                    (search.has_focus(), search.id, clear_rect, cleared)
                })
                .inner
            });
        let (search_focused, search_id, clear_rect, cleared) = search_frame.inner;
        #[cfg(test)]
        ui.ctx().data_mut(|data| {
            data.insert_temp(
                egui::Id::new("settings-search-frame"),
                search_frame.response.rect,
            );
        });
        let search_pointer = self.dialog.is_none()
            && self.language.is_none()
            && !egui::Popup::is_any_open(ctx)
            && ui.rect_contains_pointer(search_frame.response.rect)
            && !clear_rect.is_some_and(|rect| ui.rect_contains_pointer(rect));
        let focus_from_field = search_pointer
            && ctx.input(|i| {
                i.pointer.button_pressed(egui::PointerButton::Primary)
                    || i.pointer.primary_clicked()
            });
        if search_pointer {
            ctx.set_cursor_icon(egui::CursorIcon::Text);
        }
        // Do not put a clickable overlay over TextEdit: its own caret
        // and selection still own pointer events. The surrounding field
        // (including its non-interactive magnifier and shortcut) focuses
        // the same editor.
        if focus_from_field || cleared {
            *field_focus = Some(search_id);
        }
        if search_focused || focus_from_field || cleared {
            ui.painter().rect_stroke(
                search_frame.response.rect,
                5.0,
                egui::Stroke::new(1.0_f32, ui_accent(ui)),
                egui::StrokeKind::Inside,
            );
        }
    }

    fn render(&mut self, ctx: &egui::Context) {
        if let Err(error) = self.draft.refresh_calibration(std::time::Instant::now()) {
            self.result(Err(error), "");
        }
        if let Ok(raw) = u32::from_str_radix(self.draft.accent_color().trim_start_matches('#'), 16)
        {
            let color = Color32::from_rgb((raw >> 16) as u8, (raw >> 8) as u8, raw as u8);
            if color != self.ui_accent {
                self.ui_accent = color;
                for theme in [egui::Theme::Dark, egui::Theme::Light] {
                    let bg = if theme == egui::Theme::Dark {
                        Color32::from_rgb(21, 22, 23)
                    } else {
                        Color32::from_rgb(250, 250, 250)
                    };
                    let luma = |c: Color32| {
                        let linear = |v: u8| {
                            let v = f32::from(v) / 255.0;
                            if v <= 0.04045 {
                                v / 12.92
                            } else {
                                ((v + 0.055) / 1.055).powf(2.4)
                            }
                        };
                        0.2126 * linear(c.r()) + 0.7152 * linear(c.g()) + 0.0722 * linear(c.b())
                    };
                    let (a, b) = (luma(color), luma(bg));
                    let focus = if (a.max(b) + 0.05) / (a.min(b) + 0.05) >= 3.0 {
                        color
                    } else if theme == egui::Theme::Dark {
                        Color32::from_rgb(255, 130, 50)
                    } else {
                        Color32::from_rgb(165, 67, 9)
                    };
                    ctx.style_mut_of(theme, |style| {
                        style.visuals.selection.stroke.color = focus;
                        style.visuals.widgets.active.bg_stroke.color = focus;
                    });
                }
            }
        }
        if self.page == Page::Picture && self.search.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
        if self.notice.as_ref().is_some_and(|(_, error)| !error) {
            let elapsed = self.notice_at.elapsed();
            if elapsed >= std::time::Duration::from_secs(5) {
                self.notice = None;
            } else {
                ctx.request_repaint_after(
                    std::time::Duration::from_secs(5).saturating_sub(elapsed),
                );
            }
        }
        let completed = self
            .checking
            .as_ref()
            .and_then(|receiver| match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err("Release check ended unexpectedly.".into()))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            });
        if let Some(result) = completed {
            self.checking = None;
            if std::mem::take(&mut self.refresh_pending) {
                self.check(false, ctx);
            } else {
                match result {
                    Ok(result) => {
                        self.report = Some(result.report);
                        self.versions = result.versions;
                        self.player = result.player;
                    }
                    Err(error) => self.notice = Some((error, true)),
                }
            }
        }
        if !self.close_allowed
            && ctx.input(|i| i.viewport().close_requested())
            && self.draft.dirty()
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.open_dialog(Dialog::Close);
            self.language = None;
        }

        let previous_search = self.search.clone();
        if self.dialog.is_none() && self.language.is_none() {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::W)) {
                if self.draft.dirty() {
                    self.open_dialog(Dialog::Close);
                } else {
                    self.close_allowed = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            if self.draft.dirty()
                && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S))
            {
                self.open_dialog(Dialog::Review);
            }
            if !self.search.is_empty()
                && !egui::Popup::is_any_open(ctx)
                && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            {
                self.search.clear();
            }
        }
        let rail_width = if ctx.content_rect().width() < 700.0 {
            164.0
        } else {
            204.0
        };
        let mut field_focus = None;
        if ctx.content_rect().width() < 640.0 {
            egui::TopBottomPanel::top("compact-sections")
                .frame(
                    egui::Frame::new()
                        .fill(ctx.style().visuals.faint_bg_color)
                        .inner_margin(egui::Margin::symmetric(12, 8)),
                )
                .show(ctx, |ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), 36.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            let old_height = ui.spacing().interact_size.y;
                            ui.spacing_mut().interact_size.y = 36.0;
                            let response = egui::ComboBox::from_id_salt("compact-section")
                                .selected_text(self.page.name())
                                .width(146.0)
                                .height(365.0)
                                .show_ui(ui, |ui| {
                                    for page in Page::ALL {
                                        if ui
                                            .selectable_label(self.page == page, page.name())
                                            .clicked()
                                        {
                                            self.navigate(page);
                                            ui.close();
                                        }
                                    }
                                })
                                .response;
                            ui.spacing_mut().interact_size.y = old_height;
                            #[cfg(test)]
                            ctx.data_mut(|data| {
                                data.insert_temp(
                                    egui::Id::new("compact-section-rect"),
                                    response.rect,
                                )
                            });
                            response.widget_info(|| {
                                let mut info = egui::WidgetInfo::labeled(
                                    egui::WidgetType::ComboBox,
                                    ui.is_enabled(),
                                    "Settings section",
                                );
                                info.current_text_value = Some(self.page.name().to_owned());
                                info
                            });
                            self.search_box(ui, true, &mut field_focus);
                        },
                    );
                });
        } else {
            egui::SidePanel::left("sections")
                .resizable(false)
                .exact_width(rail_width)
                .frame(
                    egui::Frame::new()
                        .fill(ctx.style().visuals.faint_bg_color)
                        .inner_margin(egui::Margin::symmetric(11, 14)),
                )
                .show(ctx, |ui| {
                    self.search_box(ui, rail_width >= 200.0, &mut field_focus);
                    ui.add_space(9.0);
                    let nav_height = (ui.available_height() - 50.0).max(64.0);
                    egui::ScrollArea::vertical()
                        .id_salt("section_navigation")
                        .auto_shrink([false, false])
                        .max_height(nav_height)
                        .show(ui, |ui| {
                            #[cfg(test)]
                            ui.ctx().data_mut(|data| {
                                data.insert_temp(
                                    egui::Id::new("settings-rail-clip"),
                                    ui.clip_rect(),
                                )
                            });
                            for (title, pages) in [
                                ("Player", &Page::ALL[..6]),
                                ("Preferences", &Page::ALL[6..10]),
                            ] {
                                ui.add_space(8.0);
                                ui.label(RichText::new(title.to_uppercase()).size(10.5).weak());
                                ui.add_space(2.0);
                                for &page in pages {
                                    let active = self.page == page && self.search.is_empty();
                                    let response = nav_row(ui, page, active);
                                    if response.gained_focus() || active && self.reveal_section {
                                        response.scroll_to_me(None);
                                        if active {
                                            self.reveal_section = false;
                                        }
                                    }
                                    if response.clicked() {
                                        self.navigate(page);
                                    }
                                }
                            }
                        });
                    ui.add_space(6.0);
                    hairline(ui);
                    if nav_row(
                        ui,
                        Page::About,
                        self.page == Page::About && self.search.is_empty(),
                    )
                    .clicked()
                    {
                        self.navigate(Page::About);
                    }
                });
        }
        let margin = if ctx.content_rect().width() < 700.0 {
            15
        } else {
            28
        };
        {
            egui::TopBottomPanel::bottom("draft_footer")
                .frame(
                    egui::Frame::new()
                        .fill(ctx.style().visuals.panel_fill)
                        .inner_margin(egui::Margin::symmetric(margin, 8)),
                )
                .show(ctx, |ui| {
                    centered_column(ui, content_column_width(ui.available_width()), |ui| {
                        if let Some((message, error)) = self.notice.clone() {
                            ui.horizontal_wrapped(|ui| {
                                let color = if error {
                                    ui.visuals().error_fg_color
                                } else {
                                    ui.visuals().weak_text_color()
                                };
                                ui.label(RichText::new(message).color(color).small());
                                if ui.button("Dismiss").clicked() {
                                    self.notice = None;
                                }
                            });
                        }
                        if !self.draft.dirty() && self.notice.is_none() {
                            ui.allocate_ui_with_layout(
                                egui::vec2(ui.available_width(), 29.0),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        RichText::new(
                                            "Preferences take effect when you reopen the player.",
                                        )
                                        .small()
                                        .weak(),
                                    );
                                },
                            );
                        }
                        if self.draft.dirty() {
                            let mut actions = |ui: &mut egui::Ui| {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.add(primary(ui, "Apply")).clicked()
                                            && let Err(error) = self.apply(ctx)
                                        {
                                            self.result(Err(error), "");
                                        }
                                        if ui.button("Review").clicked() {
                                            self.open_dialog(Dialog::Review);
                                        }
                                        if ui.button("Discard").clicked() {
                                            self.open_dialog(Dialog::Discard);
                                        }
                                    },
                                );
                            };
                            if ui.available_width() < 380.0 {
                                ui.label(RichText::new("Unsaved preferences").strong());
                                actions(ui);
                            } else {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("Unsaved preferences").strong());
                                    actions(ui);
                                });
                            }
                        }
                    });
                });
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(ctx.style().visuals.panel_fill)
                    .inner_margin(egui::Margin::symmetric(margin, 18)),
            )
            .show(ctx, |ui| {
                // Reserve a gutter even while the floating scroll thumb is inactive.
                // All sections share the same bounded, centered column.
                let width = content_column_width(ui.available_width());
                let searching = !self.search.trim().is_empty();
                let mut scroll = egui::ScrollArea::vertical()
                    .id_salt((self.page.name(), searching))
                    .auto_shrink([false; 2]);
                if searching && previous_search != self.search {
                    scroll = scroll.vertical_scroll_offset(0.0);
                }
                let output = scroll.show(ui, |ui| {
                    #[cfg(test)]
                    ui.ctx().data_mut(|data| {
                        data.insert_temp(egui::Id::new("settings-content-clip"), ui.clip_rect())
                    });
                    centered_column(ui, width, |ui| {
                        self.main_content(ui);
                        ui.add_space(12.0);
                    });
                    if let Some(response) = ctx
                        .memory(egui::Memory::focused)
                        .and_then(|id| ctx.read_response(id))
                        && response.layer_id == ui.layer_id()
                        && ui.min_rect().contains(response.rect.center())
                        && response.gained_focus()
                    {
                        response.scroll_to_me(None);
                    }
                });
                if output.state.offset.y > 1.0 {
                    let left = output.inner_rect.center().x - width * 0.5;
                    ui.painter().hline(
                        left..=left + width,
                        output.inner_rect.top(),
                        egui::Stroke::new(1.0_f32, line_color(ui)),
                    );
                }
            });
        self.language_dialog(ctx);
        self.dialogs(ctx);
        // The central scroll area's focus lookup reads the editor response.
        // egui treats a click outside the editor's own text rect as focus loss,
        // so focus the surrounding field after all widget responses are read.
        if self.dialog.is_none()
            && self.language.is_none()
            && let Some(id) = field_focus
        {
            ctx.memory_mut(|memory| memory.request_focus(id));
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.render(ctx);
        if let Some(import) = self.browse.take() {
            let picker = rfd::FileDialog::new()
                .set_parent(frame)
                .add_filter("Portable preferences", &["toml"]);
            let selected = if import {
                picker.pick_file()
            } else {
                picker.set_file_name("neon-preferences.toml").save_file()
            };
            if let Some(path) = selected {
                self.transfer_path = path.to_string_lossy().into_owned();
                self.picked_path = Some(path);
                self.dialog_error = None;
            }
        }
    }
}

fn open_folder(path: &std::path::Path) -> Result<(), String> {
    let opener = if cfg!(windows) {
        "explorer.exe"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    neon_core::child_env::command(opener)
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub fn terminal(paths: &InstallPaths) -> Result<(), String> {
    use std::io::{self, Write};
    if !crate::ui::can_prompt() {
        return Err("Use neon config set or neon config reset in noninteractive sessions.".into());
    }
    let mut draft = settings::Draft::open(paths)?;
    println!("Neon Settings\nType a preference key, or help for commands.");
    loop {
        print!("settings{} > ", if draft.dirty() { " *" } else { "" });
        io::stdout().flush().map_err(|e| e.to_string())?;
        let mut line = String::new();
        if io::stdin()
            .read_line(&mut line)
            .map_err(|e| e.to_string())?
            == 0
        {
            break;
        }
        let command = line.trim();
        draft.refresh_calibration(std::time::Instant::now())?;
        match command {
            "help" => println!(
                "list      Show preferences and their current values\nreview    Show unsaved changes\napply     Save preferences\nreload    Reload preferences, keeping your edits\ndiscard   Discard unsaved changes\nquit      Close Settings\n\nType a setting key to edit it."
            ),
            "list" => {
                let resolved = draft.resolved()?;
                for desc in SETTINGS_DESCRIPTORS.iter().filter(|d| d.scope != "device") {
                    if let Some(trace) = resolved.traces.get(desc.key) {
                        println!(
                            "{}: {}{}",
                            desc.key,
                            display(&trace.effective),
                            if pinned(trace) { " (custom)" } else { "" }
                        );
                    }
                }
            }
            "review" => {
                let changes = draft.changes()?;
                if changes.is_empty() {
                    println!("No preference changes to review.");
                }
                for change in changes {
                    println!(
                        "{}: {} {} {}",
                        change.from.key,
                        change.from.explain(),
                        crate::ui::glyph("→", "->"),
                        change.to.explain()
                    );
                }
            }
            "apply" if !draft.dirty() => println!("No changes to save."),
            "apply" => match draft.apply() {
                Ok(()) => println!("Preferences saved. Reopen the player to apply them."),
                Err(e) => eprintln!("{e}"),
            },
            "reload" => match draft.reload_preserving_changes() {
                Ok(()) if draft.dirty() => println!("Preferences reloaded. Unsaved edits kept."),
                Ok(()) => println!("Preferences reloaded."),
                Err(e) => eprintln!("{e}"),
            },
            "discard" if draft.dirty() => {
                draft.discard();
                println!("Unsaved preferences discarded.");
            }
            "discard" => println!("No unsaved preferences."),
            "quit" if !draft.dirty() => break,
            "quit" => println!("Unsaved preferences. Apply or discard before quitting."),
            "" => {}
            key => {
                let Some(desc) = SETTINGS_DESCRIPTORS
                    .iter()
                    .find(|d| d.key == key && d.scope != "device")
                else {
                    println!("Unknown preference. Type list.");
                    continue;
                };
                println!(
                    "{} · {}\nEnter TOML value (quote strings), 'default' to inherit, or blank to cancel.",
                    label(key),
                    desc.accepted_values
                );
                let mut value = String::new();
                if io::stdin()
                    .read_line(&mut value)
                    .map_err(|e| e.to_string())?
                    == 0
                {
                    break;
                }
                let value = value.trim();
                if value.is_empty() {
                    continue;
                }
                let result = if value == "default" {
                    draft.edit(key, None)
                } else {
                    draft.edit(key, Some(value))
                };
                if let Err(e) = result {
                    eprintln!("{e}");
                }
            }
        }
    }
    if draft.dirty() {
        return Err("Input ended with unsaved preferences. Nothing was saved.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copied_calibration_is_bound_to_this_installation() {
        let path = std::path::Path::new("/tmp/Neon's $profile");
        let actual = calibration_command(path, "neon calibrate --workload chroma-upscale-720p");
        #[cfg(windows)]
        assert_eq!(
            actual.as_deref(),
            Some("neon --dir '/tmp/Neon''s $profile' calibrate --workload chroma-upscale-720p")
        );
        #[cfg(not(windows))]
        assert_eq!(
            actual.as_deref(),
            Some("neon --dir '/tmp/Neon'\\''s $profile' calibrate --workload chroma-upscale-720p")
        );
        assert!(calibration_command(std::path::Path::new("bad\nroot"), "neon calibrate").is_none());
    }

    fn frame_at(
        app: &mut App,
        ctx: &egui::Context,
        size: egui::Vec2,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                events,
                ..Default::default()
            },
            |ctx| app.render(ctx),
        )
    }

    fn frame(app: &mut App, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        frame_at(app, ctx, egui::vec2(560.0, 440.0), events)
    }

    fn clip(ctx: &egui::Context, id: &'static str) -> egui::Rect {
        ctx.data(|data| data.get_temp(egui::Id::new(id))).unwrap()
    }

    fn target_rect(bounds: egui::accesskit::Rect) -> egui::Rect {
        egui::Rect::from_min_max(
            egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
            egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
        )
    }

    fn target(
        output: &egui::FullOutput,
        label: &str,
        role: egui::accesskit::Role,
        index: usize,
        in_modal: bool,
        size: egui::Vec2,
    ) -> egui::Rect {
        let nodes = &output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes;
        let mut bounds = nodes
            .iter()
            .filter_map(|(_, node)| {
                (node.role() == role && node.label() == Some(label))
                    .then(|| node.bounds())
                    .flatten()
                    .map(target_rect)
            })
            .filter(|rect| {
                !in_modal || egui::Rect::from_min_size(egui::Pos2::ZERO, size).contains_rect(*rect)
            })
            .collect::<Vec<_>>();
        bounds.sort_by(|a, b| {
            a.min
                .y
                .total_cmp(&b.min.y)
                .then(a.min.x.total_cmp(&b.min.x))
        });
        *bounds
            .get(index)
            .unwrap_or_else(|| panic!("Missing button {label} index {index}"))
    }

    // Scroll actual clipped content into view using the same wheel events as
    // a user. Header/footer actions and modal controls do not use page scroll.
    fn reveal_target(
        app: &mut App,
        ctx: &egui::Context,
        size: egui::Vec2,
        label: &str,
        role: egui::accesskit::Role,
        index: usize,
        in_modal: bool,
    ) -> egui::Pos2 {
        frame_at(app, ctx, size, vec![]);
        let mut out = frame_at(app, ctx, size, vec![]);
        let mut rect = target(&out, label, role, index, in_modal, size);
        let fixed = [
            "Clear search",
            "About",
            "Apply",
            "Review",
            "Discard",
            "Dismiss",
        ];
        if !in_modal && !fixed.contains(&label) {
            let viewport = if rect.center().x < clip(ctx, "settings-content-clip").left() {
                clip(ctx, "settings-rail-clip")
            } else {
                clip(ctx, "settings-content-clip")
            };
            if !viewport.contains_rect(rect) {
                frame_at(
                    app,
                    ctx,
                    size,
                    vec![
                        egui::Event::PointerMoved(viewport.center()),
                        egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: egui::vec2(0.0, viewport.center().y - rect.center().y),
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
                for _ in 0..24 {
                    out = frame_at(app, ctx, size, vec![]);
                }
                rect = target(&out, label, role, index, in_modal, size);
            }
            assert!(
                viewport.expand(1.0).contains_rect(rect),
                "Button {label} remains clipped: {rect:?} in {viewport:?}"
            );
        }
        assert!(
            egui::Rect::from_min_size(egui::Pos2::ZERO, size).contains_rect(rect),
            "Button {label} outside window: {rect:?}"
        );
        rect.center()
    }

    fn click_page(app: &mut App, ctx: &egui::Context, page: Page) {
        frame(app, ctx, vec![]);
        let out = frame(app, ctx, vec![]);
        let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
        let selector = nodes
            .iter()
            .find_map(|(_, node)| {
                (node.role() == egui::accesskit::Role::ComboBox
                    && node.label() == Some("Settings section"))
                .then(|| node.bounds())
                .flatten()
                .map(target_rect)
            })
            .expect("Compact section selector must be accessible");
        let press = |app: &mut App, pos: egui::Pos2| {
            for pressed in [true, false] {
                frame(
                    app,
                    ctx,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
        };
        press(app, selector.center());
        let menu = frame(app, ctx, vec![]);
        let node = menu
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find_map(|(_, node)| {
                (node.role() != egui::accesskit::Role::ComboBox
                    && node.label() == Some(page.name()))
                .then(|| node.bounds())
                .flatten()
                .map(target_rect)
            })
            .expect("Requested page must appear in selector");
        assert!(
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(560.0, 440.0))
                .contains_rect(node)
        );
        press(app, node.center());
        assert!(app.page == page);
    }

    fn click(app: &mut App, ctx: &egui::Context, label: &str, in_modal: bool) {
        click_role(app, ctx, label, egui::accesskit::Role::Button, in_modal);
    }

    fn click_role(
        app: &mut App,
        ctx: &egui::Context,
        label: &str,
        role: egui::accesskit::Role,
        in_modal: bool,
    ) {
        let in_modal = in_modal || app.dialog.is_some() || app.language.is_some();
        let pos = reveal_target(app, ctx, egui::vec2(560.0, 440.0), label, role, 0, in_modal);
        for pressed in [true, false] {
            frame(
                app,
                ctx,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
    }

    fn contains_text(shape: &egui::Shape, expected: &str) -> bool {
        match shape {
            egui::Shape::Text(text) => text.galley.text().contains(expected),
            egui::Shape::Vec(shapes) => shapes.iter().any(|s| contains_text(s, expected)),
            _ => false,
        }
    }

    #[test]
    fn about_uses_running_manager_build_not_cached_release_information() {
        let root =
            std::env::temp_dir().join(format!("neon-settings-about-build-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = InstallPaths::resolve(Some(&root));
        let _cleanup = crate::Cleanup(root);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(paths.neon_toml_path(), "schema_version=2\n").unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        style(&ctx);
        let mut app = App::new(settings::Draft::open(&paths).unwrap(), Page::About, &ctx);
        app.checking = None;
        app.report = Some(check::Report {
            status: check::State::LocalVerified,
            manager_version: "stale-manager-version",
            channel: "beta",
            installed: Some("v0.0.1-beta.1".into()),
            available: None,
            installed_checksum: None,
            available_checksum: None,
            managed_files_verified: true,
            configuration_matches: true,
            runtime_checked: false,
            runtime_alternates: Vec::new(),
            generated_receipt_pending: false,
            quality_profiles_ready: true,
            quality_profile: "Balanced".into(),
            quality_profile_source: "test",
            remote_error: None,
        });
        click(&mut app, &ctx, "Build information", false);
        frame(
            &mut app,
            &ctx,
            vec![
                egui::Event::PointerMoved(egui::pos2(450.0, 320.0)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -220.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let mut output = frame(&mut app, &ctx, vec![]);
        for _ in 0..24 {
            if output
                .shapes
                .iter()
                .any(|s| contains_text(&s.shape, &format!("Manager {}", crate::BUILD_TAG)))
            {
                break;
            }
            output = frame(&mut app, &ctx, vec![]);
        }
        assert!(
            output
                .shapes
                .iter()
                .any(|s| contains_text(&s.shape, &format!("Manager {}", crate::BUILD_TAG)))
        );
        assert!(
            !output
                .shapes
                .iter()
                .any(|s| contains_text(&s.shape, "stale-manager-version"))
        );
        assert!(
            output
                .shapes
                .iter()
                .any(|s| contains_text(&s.shape, "Release: v0.0.1-beta.1"))
        );
    }

    #[test]
    fn picture_frames_with_calibration_assets() {
        use neon_core::{config::HardwareTier, workload::Workload};
        let root = std::env::temp_dir().join(format!("neon-settings-perf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = InstallPaths::resolve(Some(&root));
        let _cleanup = crate::Cleanup(root);
        std::fs::create_dir_all(paths.config_dir.join("shaders")).unwrap();
        std::fs::write(paths.neon_toml_path(), "schema_version=2\n").unwrap();
        for (i, name) in [
            "ArtCNN_C4F16.glsl",
            "ArtCNN_C4F32.glsl",
            "CfL_Prediction_Lite.glsl",
            "CfL_Prediction.glsl",
        ]
        .iter()
        .enumerate()
        {
            std::fs::write(
                paths.config_dir.join("shaders").join(name),
                vec![i as u8; 512 * 1024],
            )
            .unwrap();
        }
        let record = Workload {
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
            shaders: Workload::fingerprint(&paths.config_dir).unwrap(),
            gpu: Some("Synthetic device".into()),
            driver: Some("test".into()),
        };
        std::fs::write(
            paths.config_dir.join("neon-calibration.json"),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
        let ctx = egui::Context::default();
        style(&ctx);
        let mut app = App::new(settings::Draft::open(&paths).unwrap(), Page::Picture, &ctx);
        frame(&mut app, &ctx, vec![]);
        let started = std::time::Instant::now();
        for _ in 0..12 {
            frame(&mut app, &ctx, vec![]);
        }
        println!(
            "12 rendered Picture frames, 2 MiB shader inputs: {:?}",
            started.elapsed()
        );
        assert_eq!(
            app.draft.resolved().unwrap().effective.effective_tier(),
            HardwareTier::High
        );

        let output = frame(&mut app, &ctx, vec![]);
        assert!(
            output
                .shapes
                .iter()
                .any(|s| contains_text(&s.shape, "Measured: 24 fps High · 60 fps Balanced"))
        );
        std::fs::write(
            paths.config_dir.join("shaders").join("ArtCNN_C4F16.glsl"),
            b"changed after measurement",
        )
        .unwrap();
        app.draft
            .refresh_calibration(std::time::Instant::now() + std::time::Duration::from_secs(1))
            .unwrap();
        let output = frame(&mut app, &ctx, vec![]);
        assert!(
            output
                .shapes
                .iter()
                .any(|s| contains_text(&s.shape, "No validated workload measurement"))
        );
        assert!(output.shapes.iter().any(|s| contains_text(
            &s.shape,
            "Auto uses Lite until matching evidence is available"
        )));
        assert!(
            !output
                .shapes
                .iter()
                .any(|s| contains_text(&s.shape, "Measured: 24 fps High"))
        );
    }

    #[test]
    fn review_conflict_is_visible_and_applying_refreshes_installation_state() {
        let root =
            std::env::temp_dir().join(format!("neon-settings-interaction-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = InstallPaths::resolve(Some(&root));
        let _cleanup = crate::Cleanup(root);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let source = paths.neon_toml_path();
        std::fs::write(&source, "schema_version = 2\n").unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        style(&ctx);
        let mut app = App::new(settings::Draft::open(&paths).unwrap(), Page::Picture, &ctx);
        app.draft.edit("hardware.tier", Some("\"high\"")).unwrap();
        click(&mut app, &ctx, "Review", false);
        assert!(matches!(app.dialog, Some(Dialog::Review)));
        click(&mut app, &ctx, "Keep editing", true);
        assert!(app.dialog.is_none() && app.draft.dirty());
        assert_eq!(
            std::fs::read_to_string(&source).unwrap(),
            "schema_version = 2\n"
        );

        click(&mut app, &ctx, "Review", false);
        let external = "schema_version = 2\n[audio]\ndefault_volume = 35\n";
        std::fs::write(&source, external).unwrap();
        click(&mut app, &ctx, "Apply", true);
        assert!(matches!(app.dialog, Some(Dialog::Review)));
        assert!(
            app.dialog_error
                .as_deref()
                .is_some_and(|e| e.contains("changed"))
        );
        assert_eq!(std::fs::read_to_string(&source).unwrap(), external);
        click(&mut app, &ctx, "Keep editing", true);
        click(&mut app, &ctx, "Reload files", false);
        assert!(app.draft.dirty());
        assert!(
            !app.draft.external_change().unwrap(),
            "reload did not rebase: {:?}",
            app.notice
        );

        let (old_sender, old_receiver) = mpsc::channel();
        app.checking = Some(old_receiver);
        click(&mut app, &ctx, "Apply", false);
        assert!(!app.draft.dirty(), "Apply did not save: {:?}", app.notice);
        assert!(old_sender.send(Err("stale response".into())).is_ok());
        frame(&mut app, &ctx, vec![]);
        assert!(
            !app.notice
                .as_ref()
                .is_some_and(|(text, _)| text == "stale response")
        );
        let committed = std::fs::read_to_string(&source).unwrap();
        assert!(
            committed.contains("high") && committed.contains("default_volume = 35"),
            "{committed}"
        );
    }

    #[test]
    fn rapid_reload_retains_one_inspection_and_drops_stale_results() {
        let (paths, _cleanup) = native_test_paths("coalesced-reload", "schema_version=2\n");
        let ctx = egui::Context::default();
        style(&ctx);
        let mut app = App::new(settings::Draft::open(&paths).unwrap(), Page::Playback, &ctx);
        let (sender, receiver) = mpsc::channel();
        app.checking = Some(receiver);
        for _ in 0..16 {
            app.refresh_local(&ctx);
        }
        assert!(
            sender.send(Err("superseded inspection".into())).is_ok(),
            "Reload detached the active check instead of coalescing the pending refresh"
        );
        frame(&mut app, &ctx, vec![]);
        assert!(
            !app.notice
                .as_ref()
                .is_some_and(|(text, _)| text == "superseded inspection")
        );
        assert!(
            app.checking.is_some(),
            "Latest refresh did not begin after in-flight check"
        );
    }

    #[test]
    fn debanding_legacy_pin_is_a_two_state_switch_and_keeps_review_semantics() {
        let root =
            std::env::temp_dir().join(format!("neon-settings-deband-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = InstallPaths::resolve(Some(&root));
        let _cleanup = crate::Cleanup(root);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let source = paths.neon_toml_path();
        let initial = "schema_version=2\n[video]\ndeband_mode='auto' # legacy pin\n";
        std::fs::write(&source, initial).unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        style(&ctx);
        let mut app = App::new(settings::Draft::open(&paths).unwrap(), Page::Picture, &ctx);
        app.search = "deband".into();
        let output = frame(&mut app, &ctx, vec![]);
        assert!(
            output
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .iter()
                .any(|(_, n)| n.role() == egui::accesskit::Role::CheckBox
                    && n.label() == Some("Debanding")
                    && n.toggled() == Some(egui::accesskit::Toggled::False))
        );
        assert!(!app.draft.dirty());
        click_role(
            &mut app,
            &ctx,
            "Debanding",
            egui::accesskit::Role::CheckBox,
            false,
        );
        assert_eq!(
            app.draft.resolved().unwrap().effective.video.deband_mode,
            neon_core::config::DebandMode::On
        );
        assert_eq!(app.draft.changes().unwrap().len(), 1);
        assert_eq!(std::fs::read_to_string(&source).unwrap(), initial);
        click(&mut app, &ctx, "Review", false);
        click(&mut app, &ctx, "Apply", true);
        assert!(!app.draft.dirty());
        let saved = std::fs::read_to_string(&source).unwrap();
        assert!(saved.contains("deband_mode=\"on\" # legacy pin"), "{saved}");
        click(&mut app, &ctx, "Follow default", false);
        assert_eq!(
            app.draft.resolved().unwrap().effective.video.deband_mode,
            neon_core::config::DebandMode::Off
        );
        assert_eq!(app.draft.changes().unwrap().len(), 1);
        assert_eq!(std::fs::read_to_string(&source).unwrap(), saved);
    }

    #[test]
    fn settings_controls_preserve_draft_and_accessible_state_at_minimum_size() {
        let root =
            std::env::temp_dir().join(format!("neon-settings-controls-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = InstallPaths::resolve(Some(&root));
        let _cleanup = crate::Cleanup(root);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let source = paths.neon_toml_path();
        std::fs::write(&source, "schema_version=2\n").unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        style(&ctx);
        let mut app = App::new(settings::Draft::open(&paths).unwrap(), Page::Picture, &ctx);
        click_role(
            &mut app,
            &ctx,
            "High",
            egui::accesskit::Role::RadioButton,
            false,
        );
        assert_eq!(
            app.draft.resolved().unwrap().traces["hardware.tier"].effective,
            "\"high\""
        );
        let nodes = frame(&mut app, &ctx, vec![])
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes;
        assert!(
            nodes
                .iter()
                .any(|(_, n)| n.role() == egui::accesskit::Role::RadioButton
                    && n.label() == Some("High")
                    && n.toggled() == Some(egui::accesskit::Toggled::True))
        );
        click_page(&mut app, &ctx, Page::Privacy);
        assert_eq!(app.page.name(), "Privacy");
        let before = app.draft.resolved().unwrap().effective.ui.hub_history;
        click_role(
            &mut app,
            &ctx,
            "Remember playback",
            egui::accesskit::Role::CheckBox,
            false,
        );
        assert_eq!(
            app.draft.resolved().unwrap().effective.ui.hub_history,
            !before
        );
        let state = frame(&mut app, &ctx, vec![])
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes;
        assert!(
            state
                .iter()
                .any(|(_, n)| n.role() == egui::accesskit::Role::CheckBox
                    && n.label() == Some("Remember playback")
                    && n.toggled()
                        == Some(if before {
                            egui::accesskit::Toggled::False
                        } else {
                            egui::accesskit::Toggled::True
                        }))
        );
        // A focused switch is operable without a pointer.
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::Key {
                key: egui::Key::Space,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::Key {
                key: egui::Key::Space,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(
            app.draft.resolved().unwrap().effective.ui.hub_history,
            before
        );
        click_page(&mut app, &ctx, Page::About);
        assert!(app.page == Page::About);
        assert_eq!(
            std::fs::read_to_string(source).unwrap(),
            "schema_version=2\n"
        );
        assert!(app.draft.dirty());
    }

    fn key(app: &mut App, ctx: &egui::Context, key: egui::Key, modifiers: egui::Modifiers) {
        for pressed in [true, false] {
            frame(
                app,
                ctx,
                vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers,
                }],
            );
        }
    }

    #[test]
    fn search_terms_clear_and_popup_escape_preserve_preferences() {
        let (paths, _cleanup) = native_test_paths("search-polish", "schema_version=2\n");
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        style(&ctx);
        let mut app = App::new(settings::Draft::open(&paths).unwrap(), Page::Picture, &ctx);
        app.checking = None;
        frame(&mut app, &ctx, vec![]);
        let initial_left = clip(&ctx, "settings-content-clip").left();
        key(&mut app, &ctx, egui::Key::K, egui::Modifiers::COMMAND);
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::Text("anime picture".into())],
        );
        let out = frame(&mut app, &ctx, vec![]);
        assert!(
            (initial_left - clip(&ctx, "settings-content-clip").left()).abs() < 1.0,
            "Typing a search query must not resize the sidebar or move the content column"
        );
        assert!(
            out.shapes
                .iter()
                .any(|s| contains_text(&s.shape, "Picture mode"))
        );
        let combo = out
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .iter()
            .find_map(|(_, node)| {
                (node.role() == egui::accesskit::Role::ComboBox
                    && node.value() == Some("Automatic"))
                .then(|| node.bounds())
                .flatten()
                .map(target_rect)
            })
            .expect("Anime choice should match Picture mode");
        let pos = combo.center();
        assert!(clip(&ctx, "settings-content-clip").contains_rect(combo));
        for pressed in [true, false] {
            frame(
                &mut app,
                &ctx,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        frame(&mut app, &ctx, vec![]);
        assert!(egui::Popup::is_any_open(&ctx));
        key(&mut app, &ctx, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(!egui::Popup::is_any_open(&ctx));
        assert_eq!(app.search, "anime picture");
        click(&mut app, &ctx, "Clear search", false);
        assert!(app.search.is_empty());
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::Text("never-a-preference".into())],
        );
        let out = frame(&mut app, &ctx, vec![]);
        assert!(
            out.shapes
                .iter()
                .any(|s| contains_text(&s.shape, "No matching preferences."))
        );
        key(&mut app, &ctx, egui::Key::Tab, egui::Modifiers::NONE);
        key(&mut app, &ctx, egui::Key::Enter, egui::Modifiers::NONE);
        assert!(app.search.is_empty());
        assert!(!app.draft.dirty());
    }

    #[test]
    fn settings_keyboard_search_and_language_picker() {
        let root = std::env::temp_dir().join(format!("neon-settings-keys-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = InstallPaths::resolve(Some(&root));
        let _cleanup = crate::Cleanup(root);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let source = paths.neon_toml_path();
        std::fs::write(&source, "schema_version=2\n").unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        style(&ctx);
        let mut app = App::new(settings::Draft::open(&paths).unwrap(), Page::Sound, &ctx);
        frame(&mut app, &ctx, vec![]);
        key(&mut app, &ctx, egui::Key::K, egui::Modifiers::COMMAND);
        frame(&mut app, &ctx, vec![egui::Event::Text("subtitle".into())]);
        assert_eq!(app.search, "subtitle");
        let output = frame(&mut app, &ctx, vec![]);
        assert!(
            output
                .shapes
                .iter()
                .any(|s| contains_text(&s.shape, "Search results"))
        );
        key(&mut app, &ctx, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(app.search.is_empty());

        click(&mut app, &ctx, "English → Japanese", false);
        assert!(app.language.is_some());
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![egui::Event::Text("norwegian".into())]);
        assert_eq!(
            app.language.as_ref().unwrap().query,
            "norwegian",
            "opening language picker must focus its search, not the sidebar"
        );
        assert!(app.search.is_empty());
        key(&mut app, &ctx, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(app.language.is_none());
        assert!(!app.draft.dirty());

        click(&mut app, &ctx, "English → Japanese", false);
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![egui::Event::Text("korean".into())]);
        key(&mut app, &ctx, egui::Key::Tab, egui::Modifiers::NONE);
        key(&mut app, &ctx, egui::Key::Enter, egui::Modifiers::NONE);
        assert_eq!(app.language.as_ref().unwrap().codes, ["en", "ja", "ko"]);
        assert!(!app.draft.dirty());
        click(&mut app, &ctx, "Use languages", false);
        assert!(app.language.is_none() && app.draft.dirty());
        key(&mut app, &ctx, egui::Key::S, egui::Modifiers::COMMAND);
        assert!(matches!(app.dialog, Some(Dialog::Review)));
        key(&mut app, &ctx, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(app.dialog.is_none() && app.draft.dirty());
        key(&mut app, &ctx, egui::Key::W, egui::Modifiers::COMMAND);
        assert!(matches!(app.dialog, Some(Dialog::Close)));
        key(&mut app, &ctx, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(app.dialog.is_none() && app.draft.dirty() && !app.close_allowed);
        key(&mut app, &ctx, egui::Key::K, egui::Modifiers::COMMAND);
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::Text("fallback font".into())],
        );
        click(&mut app, &ctx, "Inter Medium", false);
        assert!(matches!(app.dialog, Some(Dialog::Font)));
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![egui::Event::Text("JetBrains".into())]);
        assert_eq!(app.font_input, "JetBrains");
        key(&mut app, &ctx, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(app.dialog.is_none() && app.draft.dirty());
        assert_eq!(
            std::fs::read_to_string(&source).unwrap(),
            "schema_version=2\n"
        );
    }

    #[test]
    fn settings_small_actions_have_readable_hit_targets() {
        let root =
            std::env::temp_dir().join(format!("neon-settings-targets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = InstallPaths::resolve(Some(&root));
        let _cleanup = crate::Cleanup(root);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(paths.neon_toml_path(), "schema_version=2\n").unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        style(&ctx);
        let mut app = App::new(settings::Draft::open(&paths).unwrap(), Page::Picture, &ctx);
        frame(&mut app, &ctx, vec![]);
        let output = frame(&mut app, &ctx, vec![]);
        let nodes = output.platform_output.accesskit_update.unwrap().nodes;
        for label in ["Reload files", "Copy command"] {
            let bounds = nodes
                .iter()
                .find_map(|(_, node)| {
                    (node.label() == Some(label) && node.role() == egui::accesskit::Role::Button)
                        .then(|| node.bounds())
                        .flatten()
                })
                .unwrap();
            assert!(
                bounds.y1 - bounds.y0 >= 26.0,
                "{label} target too short: {bounds:?}"
            );
        }
        app.navigate(Page::Sound);
        app.language = Some(LanguageEdit {
            key: "audio.alang".into(),
            codes: [
                "nn", "nb", "en", "ja", "bn", "hi", "es", "fr", "ko", "zh", "de", "ar",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            query: String::new(),
        });
        frame(&mut app, &ctx, vec![]);
        let nodes = frame(&mut app, &ctx, vec![])
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes;
        assert!(
            nodes
                .iter()
                .any(|(_, node)| node.label() == Some("Up") && node.is_disabled())
        );
        assert!(
            nodes
                .iter()
                .any(|(_, node)| node.label() == Some("Down") && !node.is_disabled())
        );
        let language_clip = clip(&ctx, "selected-language-clip");
        let mut remove_rows: Vec<_> = nodes
            .iter()
            .filter_map(|(_, node)| {
                (node.label() == Some("Remove") && node.role() == egui::accesskit::Role::Button)
                    .then(|| node.bounds())
                    .flatten()
                    .map(target_rect)
            })
            .collect();
        remove_rows.sort_by(|a, b| a.top().total_cmp(&b.top()));
        assert!(remove_rows.len() >= 4);
        assert!(
            language_clip.expand(1.0).contains_rect(remove_rows[2]),
            "Third row clipped: {:?}, viewport {language_clip:?}",
            remove_rows[2]
        );
        assert!(
            remove_rows[3].top() >= language_clip.bottom() - 1.0,
            "Fourth row leaves an orphaned sliver: {:?}, viewport {language_clip:?}",
            remove_rows[3]
        );
        for label in ["Up", "Down", "Remove"] {
            let positions: Vec<_> = nodes
                .iter()
                .filter_map(|(_, node)| {
                    (node.label() == Some(label) && node.role() == egui::accesskit::Role::Button)
                        .then(|| node.bounds())
                        .flatten()
                        .filter(|b| b.y0 >= 0.0 && b.y1 <= 440.0)
                        .map(|b| b.x0)
                })
                .collect();
            assert!(positions.len() >= 3);
            assert!(
                positions.iter().all(|x| (*x - positions[0]).abs() < 1.0),
                "{label} column moves with language name: {positions:?}"
            );
        }
        for label in ["Up", "Down", "Remove", "Use languages"] {
            let bounds = nodes
                .iter()
                .filter_map(|(_, node)| {
                    (node.label() == Some(label) && node.role() == egui::accesskit::Role::Button)
                        .then(|| node.bounds())
                        .flatten()
                })
                .find(|bounds| {
                    bounds.x0 >= 0.0 && bounds.x1 <= 560.0 && bounds.y0 >= 0.0 && bounds.y1 <= 440.0
                })
                .unwrap_or_else(|| panic!("No visible {label} target"));
            assert!(
                bounds.y1 - bounds.y0 >= 26.0,
                "{label} target too short: {bounds:?}"
            );
            assert!(
                bounds.x0 >= 0.0 && bounds.x1 <= 560.0 && bounds.y0 >= 0.0 && bounds.y1 <= 440.0,
                "{label} target outside minimum window: {bounds:?}"
            );
        }
    }

    #[test]
    fn dependent_preference_notes_follow_draft_without_changing_values() {
        let root =
            std::env::temp_dir().join(format!("neon-settings-dependencies-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = InstallPaths::resolve(Some(&root));
        let _cleanup = crate::Cleanup(root);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let source = paths.neon_toml_path();
        std::fs::write(&source, "schema_version=2\n").unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        style(&ctx);
        let mut app = App::new(settings::Draft::open(&paths).unwrap(), Page::Playback, &ctx);
        let visible = |app: &mut App, text: &str| {
            // Semantic assertions use a roomy viewport. Compact scrolling and
            // keyboard reachability are tested separately using actual clips.
            let size = egui::vec2(1060.0, 1320.0);
            frame_at(app, &ctx, size, vec![]);
            frame_at(app, &ctx, size, vec![])
                .shapes
                .iter()
                .any(|s| contains_text(&s.shape, text))
        };
        let chapter = "Inactive until chapter detection is on.";
        assert!(!visible(&mut app, chapter));
        click_role(
            &mut app,
            &ctx,
            "Chapter detection",
            egui::accesskit::Role::CheckBox,
            false,
        );
        assert!(visible(&mut app, chapter));
        click_role(
            &mut app,
            &ctx,
            "Automatic skipping",
            egui::accesskit::Role::CheckBox,
            false,
        );
        assert!(app.draft.resolved().unwrap().effective.skip.auto_skip);
        assert!(visible(&mut app, chapter));
        click_page(&mut app, &ctx, Page::Privacy);
        assert!(visible(&mut app, chapter));
        click_role(
            &mut app,
            &ctx,
            "Remember playback",
            egui::accesskit::Role::CheckBox,
            false,
        );
        assert!(visible(&mut app, "Inactive while playback history is off."));
        assert!(app.draft.resolved().unwrap().effective.ui.show_recent);
        click_role(
            &mut app,
            &ctx,
            "Remember playback",
            egui::accesskit::Role::CheckBox,
            false,
        );
        assert!(!visible(
            &mut app,
            "Inactive while playback history is off."
        ));
        app.navigate(Page::Playback);
        click_role(
            &mut app,
            &ctx,
            "Show home when idle",
            egui::accesskit::Role::CheckBox,
            false,
        );
        click_role(
            &mut app,
            &ctx,
            "Chapter detection",
            egui::accesskit::Role::CheckBox,
            false,
        );
        assert!(!visible(&mut app, chapter));
        assert!(app.draft.resolved().unwrap().effective.skip.auto_skip);
        app.navigate(Page::Privacy);
        assert!(visible(&mut app, "Inactive while the idle home is off."));
        app.navigate(Page::Streaming);
        click_role(
            &mut app,
            &ctx,
            "Adaptive cache",
            egui::accesskit::Role::CheckBox,
            false,
        );
        assert!(visible(
            &mut app,
            "Adaptive sizing and temporary disk buffering are inactive."
        ));
        app.search = "temporary disk buffer".into();
        assert!(visible(&mut app, "Inactive while adaptive cache is off."));
        app.navigate(Page::Subtitles);
        click_role(
            &mut app,
            &ctx,
            "Smart subtitles",
            egui::accesskit::Role::CheckBox,
            false,
        );
        assert!(visible(
            &mut app,
            "Automatic role preferences and startup subtitle mode are inactive."
        ));
        app.search = "full dialogue".into();
        assert!(visible(
            &mut app,
            "Automatic role selection is inactive while smart subtitles are off."
        ));
        app.edit("subtitles.smart_subs", Some("true"));
        app.edit("subtitles.default_mode", Some("\"off\""));
        assert!(visible(&mut app, "Applies when subtitles are enabled."));
        app.search = "subtitle mode".into();
        assert!(visible(
            &mut app,
            "Starts with subtitles off; role preferences apply when enabled."
        ));
        assert!(
            app.draft
                .resolved()
                .unwrap()
                .effective
                .subtitles
                .always_dialogue
        );
        assert_eq!(
            std::fs::read_to_string(source).unwrap(),
            "schema_version=2\n"
        );
    }

    #[test]
    fn settings_ram_estimate_and_dual_language_requirements_are_truthful() {
        use neon_core::config::SubtitleMode;
        let root =
            std::env::temp_dir().join(format!("neon-settings-estimate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = InstallPaths::resolve(Some(&root));
        let _cleanup = crate::Cleanup(root);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let source = paths.neon_toml_path();
        std::fs::write(&source, "schema_version=2\n").unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        style(&ctx);
        let mut app = App::new(
            settings::Draft::open(&paths).unwrap(),
            Page::Streaming,
            &ctx,
        );
        let visible = |app: &mut App, text: &str| {
            // Semantic assertions use a roomy viewport. Compact scrolling and
            // keyboard reachability are tested separately using actual clips.
            let size = egui::vec2(1060.0, 1320.0);
            frame_at(app, &ctx, size, vec![]);
            frame_at(app, &ctx, size, vec![])
                .shapes
                .iter()
                .any(|s| contains_text(&s.shape, text))
        };
        assert!(visible(&mut app, "RAM estimate (MiB)"));
        assert!(visible(
            &mut app,
            "Used to calculate cache limits; 0 uses detected RAM."
        ));
        assert!(!visible(&mut app, "RAM cap"));
        app.edit("cache.ram_override_mib", Some("8192"));
        app.navigate(Page::Subtitles);
        app.search = "subtitle mode".into();
        let note = "Dual needs preferred subtitle languages.";
        app.edit("subtitles.default_mode", Some("\"dual\""));
        assert!(!visible(&mut app, note));
        app.edit("subtitles.slang", Some("[]"));
        assert!(visible(&mut app, note));
        app.edit("subtitles.smart_subs", Some("false"));
        assert!(!visible(&mut app, note));
        app.edit("subtitles.smart_subs", Some("true"));
        for mode in ["primary", "off"] {
            app.edit("subtitles.default_mode", Some(&format!("\"{mode}\"")));
            assert!(!visible(&mut app, note));
        }
        app.edit("subtitles.default_mode", Some("\"dual\""));
        assert!(visible(&mut app, note));
        assert_eq!(
            std::fs::read_to_string(&source).unwrap(),
            "schema_version=2\n"
        );
        click(&mut app, &ctx, "Apply", false);
        assert!(!app.draft.dirty());
        let actual = settings::Draft::open(&paths)
            .unwrap()
            .resolved()
            .unwrap()
            .effective;
        assert_eq!(actual.cache.ram_override_mib, 8192);
        assert_eq!(actual.subtitles.default_mode, SubtitleMode::Dual);
        assert!(actual.subtitles.smart_subs && actual.subtitles.slang.is_empty());
    }

    #[test]
    fn settings_configuration_copies_exact_unicode_path() {
        let root = std::env::temp_dir()
            .join(format!("neon-settings-path-{}", std::process::id()))
            .join("Café বাংলা 日本語")
            .join("An extended portable installation location");
        let _ = std::fs::remove_dir_all(&root);
        let paths = InstallPaths::resolve(Some(&root));
        let _cleanup = crate::Cleanup(root);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(paths.neon_toml_path(), "schema_version=2\n").unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        style(&ctx);
        let mut app = App::new(
            settings::Draft::open(&paths).unwrap(),
            Page::Configuration,
            &ctx,
        );
        frame(&mut app, &ctx, vec![]);
        let out = frame(&mut app, &ctx, vec![]);
        let bounds = out
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .iter()
            .find_map(|(_, node)| {
                (node.label() == Some("Copy path"))
                    .then(|| node.bounds())
                    .flatten()
            })
            .unwrap();
        let pos = egui::pos2(
            ((bounds.x0 + bounds.x1) / 2.0) as f32,
            ((bounds.y0 + bounds.y1) / 2.0) as f32,
        );
        let mut copied = None;
        for pressed in [true, false] {
            let out = frame(
                &mut app,
                &ctx,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            for command in out.platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = command {
                    copied = Some(text);
                }
            }
        }
        assert_eq!(copied.as_deref(), Some(paths.config_dir.to_str().unwrap()));
        assert!(!app.draft.dirty());
        ctx.fonts_mut(|fonts| {
            let family = path_family();
            let configured = fonts.definitions().families.get(&family).unwrap();
            assert!(!configured.is_empty());
            let configured = configured.clone();
            let normal = fonts.definitions().families.get(&egui::FontFamily::Monospace).unwrap();
            assert!(!normal.iter().any(|name| name.starts_with("path-")));
            let bytes: usize = fonts.definitions().font_data.iter().filter(|(name,_)|name.starts_with("path-")).map(|(_,font)|font.font.len()).sum();
            assert!(bytes <= 32 * 1024 * 1024);
            let bengali = fonts.has_glyphs(&egui::FontId::new(11.0,family.clone()),"বাংলা");
            let japanese = fonts.has_glyphs(&egui::FontId::new(11.0,family),"日本語");
            if configured.iter().any(|name|name=="path-bengali") {
                assert!(bengali);
            }
            if configured.iter().any(|name|name=="path-cjk") {
                assert!(japanese);
            }
            eprintln!("Path glyph coverage Bengali={bengali} Japanese={japanese}; {bytes} bytes of targeted system font data");
        });
    }

    #[test]
    fn compact_selector_reaches_every_page_and_keeps_search_and_draft() {
        let (paths, _cleanup) = native_test_paths("compact-selector", "schema_version=2\n");
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        style(&ctx);
        let mut app = App::new(settings::Draft::open(&paths).unwrap(), Page::Picture, &ctx);
        app.checking = None;
        app.draft.edit("video.deband_mode", Some("\"on\"")).unwrap();
        for page in Page::ALL {
            click_page(&mut app, &ctx, page);
            assert!(app.draft.dirty());
            assert!(clip(&ctx, "settings-content-clip").width() > 500.0);
            let section = clip(&ctx, "compact-section-rect");
            let search = clip(&ctx, "settings-search-frame");
            assert!(
                (section.center().y - search.center().y).abs() <= 1.0,
                "Compact header controls misaligned: section {section:?}, search {search:?}"
            );
            assert!(
                (section.height() - search.height()).abs() <= 1.0,
                "Compact header control height mismatch: section {section:?}, search {search:?}"
            );
        }
        key(&mut app, &ctx, egui::Key::K, egui::Modifiers::COMMAND);
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::Text("picture mode".into())],
        );
        assert_eq!(app.search, "picture mode");
        key(&mut app, &ctx, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(app.search.is_empty());
        // Traverse actual focus order from search. The selector is reachable
        // via keyboard without a programmatic focus request.
        key(&mut app, &ctx, egui::Key::K, egui::Modifiers::COMMAND);
        let mut focused = false;
        for _ in 0..32 {
            key(&mut app, &ctx, egui::Key::Tab, egui::Modifiers::NONE);
            let out = frame(&mut app, &ctx, vec![]);
            let tree = out.platform_output.accesskit_update.unwrap();
            if tree.nodes.iter().any(|(id, node)| {
                *id == tree.focus
                    && node.role() == egui::accesskit::Role::ComboBox
                    && node.label() == Some("Settings section")
            }) {
                focused = true;
                break;
            }
        }
        assert!(focused, "Tab must reach compact page selector");
        key(&mut app, &ctx, egui::Key::Enter, egui::Modifiers::NONE);
        let out = frame(&mut app, &ctx, vec![]);
        assert!(egui::Popup::is_any_open(&ctx));
        for page in Page::ALL {
            assert!(
                out.platform_output
                    .accesskit_update
                    .as_ref()
                    .unwrap()
                    .nodes
                    .iter()
                    .any(|(_, node)| node.label() == Some(page.name()))
            );
        }
        key(&mut app, &ctx, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(!egui::Popup::is_any_open(&ctx));
        assert!(app.draft.dirty());
        assert_eq!(
            std::fs::read_to_string(paths.neon_toml_path()).unwrap(),
            "schema_version=2\n"
        );
    }

    #[test]
    fn settings_minimum_rail_and_content_scroll_with_keyboard() {
        let root =
            std::env::temp_dir().join(format!("neon-settings-scroll-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = InstallPaths::resolve(Some(&root));
        let _cleanup = crate::Cleanup(root);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(paths.neon_toml_path(), "schema_version=2\n").unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        style(&ctx);
        let mut app = App::new(settings::Draft::open(&paths).unwrap(), Page::Playback, &ctx);
        let frame = |app: &mut App, ctx: &egui::Context, events| {
            frame_at(app, ctx, egui::vec2(680.0, 440.0), events)
        };
        let key = |app: &mut App, ctx: &egui::Context, key, modifiers| {
            for pressed in [true, false] {
                frame(
                    app,
                    ctx,
                    vec![egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers,
                    }],
                );
            }
        };
        frame(&mut app, &ctx, vec![]);
        key(&mut app, &ctx, egui::Key::K, egui::Modifiers::COMMAND);
        let mut found = false;
        let mut reached = std::collections::BTreeSet::new();
        for _ in 0..16 {
            key(&mut app, &ctx, egui::Key::Tab, egui::Modifiers::NONE);
            let mut out = frame(&mut app, &ctx, vec![]);
            for _ in 0..24 {
                out = frame(&mut app, &ctx, vec![]);
            }
            let tree = out.platform_output.accesskit_update.unwrap();
            if let Some((_, node)) = tree.nodes.iter().find(|(id, _)| *id == tree.focus)
                && let Some(label) = node.label()
                && ["Privacy", "Appearance", "Updates", "Configuration"].contains(&label)
            {
                let bounds = node.bounds().unwrap();
                assert!(
                    clip(&ctx, "settings-rail-clip")
                        .expand(1.0)
                        .contains_rect(target_rect(bounds)),
                    "keyboard focus is clipped in the rail: {label}: {bounds:?}"
                );
                reached.insert(label.to_owned());
                if label == "Configuration" {
                    found = true;
                    break;
                }
            }
        }
        assert!(found, "Tab must reach Configuration");
        assert_eq!(
            reached.len(),
            4,
            "all lower navigation entries must be visible when focused"
        );
        key(&mut app, &ctx, egui::Key::Enter, egui::Modifiers::NONE);
        assert!(app.page == Page::Configuration);
        let settled = |app: &mut App| {
            let mut out = frame(app, &ctx, vec![]);
            for _ in 0..24 {
                out = frame(app, &ctx, vec![]);
            }
            out
        };
        let nav_bounds = |out: &egui::FullOutput, label: &str| {
            out.platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .nodes
                .iter()
                .find_map(|(_, node)| {
                    (node.label() == Some(label) && node.role() == egui::accesskit::Role::Button)
                        .then(|| node.bounds())
                        .flatten()
                })
                .unwrap()
        };
        frame(
            &mut app,
            &ctx,
            vec![
                egui::Event::PointerMoved(egui::pos2(70.0, 180.0)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, 450.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let scrolled_away = target_rect(nav_bounds(&settled(&mut app), "Configuration"));
        assert!(
            scrolled_away.bottom() > clip(&ctx, "settings-rail-clip").bottom() + 1.0,
            "manual scrolling away from selected page must not be forced back"
        );
        frame(
            &mut app,
            &ctx,
            vec![
                egui::Event::PointerMoved(egui::pos2(70.0, 180.0)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -450.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let restored = target_rect(nav_bounds(&settled(&mut app), "Configuration"));
        assert!(
            clip(&ctx, "settings-rail-clip")
                .expand(1.0)
                .contains_rect(restored)
        );
        app.navigate(Page::Subtitles);
        key(&mut app, &ctx, egui::Key::K, egui::Modifiers::COMMAND);
        found = false;
        for _ in 0..32 {
            key(&mut app, &ctx, egui::Key::Tab, egui::Modifiers::NONE);
            let tree = settled(&mut app).platform_output.accesskit_update.unwrap();
            if let Some((_, node)) = tree.nodes.iter().find(|(id, _)| *id == tree.focus)
                && node.label() == Some("Inter Medium")
            {
                let bounds = node.bounds().unwrap();
                assert!(
                    clip(&ctx, "settings-content-clip")
                        .expand(1.0)
                        .contains_rect(target_rect(bounds)),
                    "focused fallback-font control clipped: {bounds:?}"
                );
                found = true;
                break;
            }
        }
        assert!(
            found,
            "keyboard must reach fallback font beyond initial content viewport"
        );
        key(&mut app, &ctx, egui::Key::Enter, egui::Modifiers::NONE);
        assert!(matches!(app.dialog, Some(Dialog::Font)));
        key(&mut app, &ctx, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(app.dialog.is_none());
        frame(
            &mut app,
            &ctx,
            vec![
                egui::Event::PointerMoved(egui::pos2(430.0, 250.0)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -600.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert!(
            settled(&mut app)
                .shapes
                .iter()
                .any(|shape| contains_text(&shape.shape, "Plain-text subtitle preview"))
        );

        app.navigate(Page::Sound);
        app.language = Some(LanguageEdit {
            key: "audio.alang".into(),
            codes: [
                "nn", "nb", "en", "ja", "bn", "hi", "es", "fr", "ko", "zh", "de", "ar",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            query: String::new(),
        });
        app.focus_picker = true;
        settled(&mut app);
        let mut focused_last_action = false;
        for _ in 0..6 {
            key(&mut app, &ctx, egui::Key::Tab, egui::Modifiers::SHIFT);
            let tree = settled(&mut app).platform_output.accesskit_update.unwrap();
            let focus = tree
                .nodes
                .iter()
                .find(|(id, _)| *id == tree.focus)
                .map(|(_, node)| node)
                .unwrap();
            if focus.label() == Some("Up") {
                let bounds = focus.bounds().unwrap();
                assert!(
                    bounds.y0 >= 75.0 && bounds.y1 <= 216.0,
                    "focused ordered-language action clipped: {bounds:?}"
                );
                focused_last_action = true;
                break;
            }
        }
        assert!(
            focused_last_action,
            "Shift+Tab must reach last ordered language action"
        );
        key(&mut app, &ctx, egui::Key::Enter, egui::Modifiers::NONE);
        assert_eq!(&app.language.as_ref().unwrap().codes[10..], ["ar", "de"]);
        // A keyboard user's focus must follow the language, not its old row.
        // Repeating the move should move Arabic again, not German.
        settled(&mut app);
        key(&mut app, &ctx, egui::Key::Enter, egui::Modifiers::NONE);
        assert_eq!(
            &app.language.as_ref().unwrap().codes[9..],
            ["ar", "zh", "de"]
        );
        key(&mut app, &ctx, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(app.language.is_none());
        app.language = Some(LanguageEdit {
            key: "audio.alang".into(),
            codes: vec!["en".into(), "ja".into()],
            query: String::new(),
        });
        app.focus_picker = true;
        settled(&mut app);
        let mut found_result = false;
        for _ in 0..20 {
            key(&mut app, &ctx, egui::Key::Tab, egui::Modifiers::NONE);
            let tree = settled(&mut app).platform_output.accesskit_update.unwrap();
            if let Some((_, node)) = tree.nodes.iter().find(|(id, _)| *id == tree.focus)
                && node.label() == Some("Arabic (ar)")
            {
                let bounds = node.bounds().unwrap();
                let footer = tree
                    .nodes
                    .iter()
                    .find_map(|(_, node)| {
                        (node.label() == Some("Use languages"))
                            .then(|| node.bounds())
                            .flatten()
                    })
                    .unwrap();
                assert!(
                    bounds.y0 >= 100.0 && bounds.y1 <= footer.y0,
                    "focused available language clipped: {bounds:?}"
                );
                found_result = true;
                break;
            }
        }
        assert!(found_result);
        key(&mut app, &ctx, egui::Key::Enter, egui::Modifiers::NONE);
        assert_eq!(app.language.as_ref().unwrap().codes, ["en", "ja", "ar"]);
        key(&mut app, &ctx, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(app.language.is_none());
        assert!(!app.draft.dirty());
    }

    fn native_test_paths(name: &str, saved: &str) -> (InstallPaths, crate::Cleanup) {
        let root =
            std::env::temp_dir().join(format!("neon-settings-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = InstallPaths::resolve(Some(&root));
        let cleanup = crate::Cleanup(root);
        std::fs::create_dir_all(paths.config_dir.join("fonts")).unwrap();
        if let Some(font_dir) = std::env::var_os("NEON_PINNED_FONTS") {
            for name in [
                "Inter-Regular.ttf",
                "Inter-SemiBold.ttf",
                "JetBrainsMono-Regular.ttf",
            ] {
                std::fs::copy(
                    std::path::Path::new(&font_dir).join(name),
                    paths.config_dir.join("fonts").join(name),
                )
                .unwrap();
            }
        }
        std::fs::write(paths.neon_toml_path(), saved).unwrap();
        (paths, cleanup)
    }

    fn native_config_app(paths: &InstallPaths) -> (egui::Context, App) {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        style(&ctx);
        let app = App::new(
            settings::Draft::open(paths).unwrap(),
            Page::Configuration,
            &ctx,
        );
        (ctx, app)
    }

    fn desktop_frame(
        app: &mut App,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1060.0, 710.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| app.render(ctx),
        )
    }

    fn desktop_press(app: &mut App, ctx: &egui::Context, pos: egui::Pos2) -> egui::FullOutput {
        desktop_frame(
            app,
            ctx,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        desktop_frame(
            app,
            ctx,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        )
    }

    fn desktop_click(
        app: &mut App,
        ctx: &egui::Context,
        label: &str,
        index: usize,
    ) -> egui::FullOutput {
        let in_modal = app.dialog.is_some() || app.language.is_some();
        let pos = reveal_target(
            app,
            ctx,
            egui::vec2(1060.0, 710.0),
            label,
            egui::accesskit::Role::Button,
            index,
            in_modal,
        );
        desktop_press(app, ctx, pos)
    }

    fn type_transfer_path(app: &mut App, ctx: &egui::Context, path: &std::path::Path) {
        desktop_frame(app, ctx, vec![]);
        let output = desktop_frame(app, ctx, vec![]);
        let bounds = output
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .iter()
            .find_map(|(_, node)| {
                (node.role() == egui::accesskit::Role::TextInput)
                    .then(|| node.bounds())
                    .flatten()
                    .filter(|b| b.x0 > 220.0)
            })
            .unwrap();
        desktop_press(
            app,
            ctx,
            egui::pos2(
                ((bounds.x0 + bounds.x1) / 2.0) as f32,
                ((bounds.y0 + bounds.y1) / 2.0) as f32,
            ),
        );
        desktop_frame(
            app,
            ctx,
            vec![
                egui::Event::Key {
                    key: egui::Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                },
                egui::Event::Key {
                    key: egui::Key::A,
                    physical_key: None,
                    pressed: false,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                },
                egui::Event::Text(path.to_string_lossy().into_owned()),
            ],
        );
        assert_eq!(app.transfer_path, path.to_string_lossy());
    }

    #[test]
    fn native_import_replacement_survives_related_reload_and_conflicts_with_source_changes() {
        let saved = "schema_version=2\n# Original preferences\n";
        let (paths, _cleanup) = native_test_paths("import-reload", saved);
        let source = paths.neon_toml_path();
        let portable = paths.root_dir.join("portable-β.toml");
        std::fs::write(&portable, "schema_version=2\n[hardware]\ntier=\"high\"\n").unwrap();
        let (ctx, mut app) = native_config_app(&paths);
        app.edit("audio.default_volume", Some("35"));
        desktop_click(&mut app, &ctx, "Import preferences", 0);
        assert!(matches!(
            app.dialog,
            Some(Dialog::Transfer { import: true })
        ));
        type_transfer_path(&mut app, &ctx, &portable);
        desktop_click(&mut app, &ctx, "Replace draft", 0);
        assert!(matches!(app.dialog, Some(Dialog::Review)));
        assert_eq!(
            app.draft.resolved().unwrap().effective.audio.default_volume,
            70
        );
        assert_eq!(std::fs::read_to_string(&source).unwrap(), saved);
        desktop_click(&mut app, &ctx, "Keep editing", 0);
        let before = app.draft.changes().unwrap().len();
        std::fs::write(
            paths.config_dir.join("user.conf"),
            "# External personal change\n",
        )
        .unwrap();
        desktop_click(&mut app, &ctx, "Reload files", 0);
        assert!(app.notice.as_ref().is_some_and(|(_, error)| !error));
        assert_eq!(app.draft.changes().unwrap().len(), before);
        assert!(app.draft.dirty());
        let external = "schema_version=2\n[ui]\nhub_history=false\n";
        std::fs::write(&source, external).unwrap();
        desktop_click(&mut app, &ctx, "Reload files", 0);
        assert!(
            app.notice
                .as_ref()
                .is_some_and(|(message, error)| *error && message.contains("replacement")),
            "unexpected notice {:?}",
            app.notice
        );
        let actual = app.draft.resolved().unwrap().effective;
        assert!(
            actual.ui.hub_history,
            "external source changes must not silently merge into a portable replacement"
        );
        assert_eq!(actual.hardware.tier, neon_core::config::TierSetting::High);
        assert_eq!(std::fs::read_to_string(&source).unwrap(), external);
        let original_portable = std::fs::read(&portable).unwrap();
        desktop_frame(
            &mut app,
            &ctx,
            vec![
                egui::Event::PointerMoved(egui::pos2(680.0, 510.0)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -600.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        for _ in 0..24 {
            desktop_frame(&mut app, &ctx, vec![]);
        }
        desktop_click(&mut app, &ctx, "Export preferences", 0);
        assert!(matches!(
            app.dialog,
            Some(Dialog::Transfer { import: false })
        ));
        type_transfer_path(&mut app, &ctx, &portable);
        desktop_click(&mut app, &ctx, "Export", 0);
        assert!(matches!(
            app.dialog,
            Some(Dialog::Transfer { import: false })
        ));
        assert!(
            app.dialog_error
                .as_deref()
                .is_some_and(|text| text.contains("not overwritten"))
        );
        assert_eq!(std::fs::read(&portable).unwrap(), original_portable);
        let exported = paths.root_dir.join("exported.toml");
        type_transfer_path(&mut app, &ctx, &exported);
        assert!(
            app.dialog_error.is_none(),
            "an error for the previous path must disappear when the path changes"
        );
        desktop_click(&mut app, &ctx, "Export", 0);
        assert!(app.dialog.is_none());
        assert!(
            app.notice
                .as_ref()
                .is_some_and(|(message, error)| !*error && message.contains("exported"))
        );
        assert_eq!(
            std::fs::read_to_string(&exported).unwrap(),
            neon_core::config::sparse::portable(&std::fs::read_to_string(&portable).unwrap())
                .unwrap()
        );
        assert_eq!(std::fs::read_to_string(&source).unwrap(), external);

        let close_request = |app: &mut App| {
            let mut raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1060.0, 710.0),
                )),
                ..Default::default()
            };
            raw.viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .events
                .push(egui::ViewportEvent::Close);
            ctx.run(raw, |ctx| app.render(ctx))
        };
        let output = close_request(&mut app);
        assert!(
            output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::CancelClose)
        );
        assert!(matches!(app.dialog, Some(Dialog::Close)));
        let output = desktop_frame(&mut app, &ctx, vec![]);
        assert!(
            output
                .shapes
                .iter()
                .any(|shape| contains_text(&shape.shape, "This draft has not been saved."))
        );
        let output = desktop_click(&mut app, &ctx, "Save and close", 0);
        assert!(
            !output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::Close)
        );
        assert!(matches!(app.dialog, Some(Dialog::Close)));
        assert!(
            app.dialog_error
                .as_deref()
                .is_some_and(|text| text.contains("changed"))
        );
        assert!(!app.close_allowed && app.draft.dirty());
        desktop_click(&mut app, &ctx, "Keep editing", 0);
        assert!(app.dialog.is_none());
        let output = close_request(&mut app);
        assert!(
            output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::CancelClose)
        );
        let output = desktop_click(&mut app, &ctx, "Discard and close", 0);
        assert!(
            output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::Close)
        );
        assert!(app.close_allowed && !app.draft.dirty());
        assert_eq!(std::fs::read_to_string(&source).unwrap(), external);
    }

    #[test]
    fn native_configuration_and_transfer_do_not_claim_success_on_errors() {
        let saved = "schema_version = 2\n";
        let (paths, _cleanup) = native_test_paths("file-actions", saved);
        let source = paths.neon_toml_path();
        let personal = "# Personal config\nvolume=35\n";
        let generated = "# Generated config\nvo=gpu-next\n";
        std::fs::write(paths.config_dir.join("user.conf"), personal).unwrap();
        std::fs::write(paths.config_dir.join("mpv.conf"), generated).unwrap();
        let legacy = paths.root_dir.join("legacy.toml");
        std::fs::write(
            &legacy,
            include_str!("legacy_v1_defaults.toml")
                .replace("default_volume = 70", "default_volume = 55"),
        )
        .unwrap();
        let invalid = paths.root_dir.join("bad.toml");
        std::fs::write(&invalid, "not a valid document").unwrap();
        let matching = paths.root_dir.join("matches.toml");
        std::fs::write(&matching, saved).unwrap();
        let (ctx, mut app) = native_config_app(&paths);
        let escape = |app: &mut App| {
            for pressed in [true, false] {
                desktop_frame(
                    app,
                    &ctx,
                    vec![egui::Event::Key {
                        key: egui::Key::Escape,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
        };
        let top = |app: &mut App| {
            desktop_frame(
                app,
                &ctx,
                vec![
                    egui::Event::PointerMoved(egui::pos2(680.0, 410.0)),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, 1200.0),
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            for _ in 0..24 {
                desktop_frame(app, &ctx, vec![]);
            }
        };
        desktop_click(&mut app, &ctx, "Edit", 0);
        assert!(matches!(
            app.dialog,
            Some(Dialog::Generated(settings::ConfigFile::Mpv))
        ));
        let output = desktop_frame(&mut app, &ctx, vec![]);
        assert!(
            output
                .shapes
                .iter()
                .any(|shape| contains_text(&shape.shape, "Edit generated configuration?"))
        );
        assert!(
            output
                .shapes
                .iter()
                .any(|shape| contains_text(&shape.shape, "Use personal override files"))
        );
        escape(&mut app);
        assert!(app.dialog.is_none());
        assert_eq!(
            std::fs::read_to_string(paths.config_dir.join("mpv.conf")).unwrap(),
            generated
        );
        desktop_click(&mut app, &ctx, "View", 1);
        assert_eq!(
            app.file
                .as_ref()
                .map(|(file, content)| (file.filename(), content.as_str())),
            Some(("user.conf", personal))
        );
        for _ in 0..24 {
            desktop_frame(&mut app, &ctx, vec![]);
        }
        let output = desktop_click(&mut app, &ctx, "Copy", 0);
        assert!(output.platform_output.commands.iter().any(
            |command| matches!(command,egui::OutputCommand::CopyText(text) if text==personal)
        ));
        desktop_click(&mut app, &ctx, "Close view", 0);
        assert!(app.file.is_none());
        top(&mut app);
        desktop_click(&mut app, &ctx, "View", 3);
        assert_eq!(
            app.file
                .as_ref()
                .map(|(file, content)| (file.filename(), content.as_str())),
            Some(("mpv.conf", generated))
        );
        for _ in 0..24 {
            desktop_frame(&mut app, &ctx, vec![]);
        }
        let output = desktop_click(&mut app, &ctx, "Copy", 0);
        assert!(output.platform_output.commands.iter().any(
            |command| matches!(command,egui::OutputCommand::CopyText(text) if text==generated)
        ));
        top(&mut app);
        desktop_click(&mut app, &ctx, "View", 4);
        assert!(
            app.file.is_none(),
            "failed view must not leave a different file's Copy action visible"
        );
        assert!(
            app.notice
                .as_ref()
                .is_some_and(|(message, error)| *error && message.contains("input.conf"))
        );
        top(&mut app);
        desktop_click(&mut app, &ctx, "View", 1);
        assert!(
            app.file
                .as_ref()
                .is_some_and(|(file, _)| file.filename() == "user.conf")
        );
        assert!(
            app.notice.is_none(),
            "successful view must not retain the former view error"
        );
        for _ in 0..24 {
            desktop_frame(&mut app, &ctx, vec![]);
        }
        desktop_click(&mut app, &ctx, "Close view", 0);
        top(&mut app);
        desktop_click(&mut app, &ctx, "Import preferences", 0);
        type_transfer_path(&mut app, &ctx, &legacy);
        desktop_click(&mut app, &ctx, "Load draft", 0);
        assert!(matches!(
            app.dialog,
            Some(Dialog::Transfer { import: true })
        ));
        assert!(
            app.dialog_error
                .as_deref()
                .is_some_and(|text| text.contains("--inherit-legacy-defaults"))
        );
        assert!(!app.draft.dirty());
        type_transfer_path(&mut app, &ctx, &invalid);
        assert!(app.dialog_error.is_none());
        desktop_click(&mut app, &ctx, "Load draft", 0);
        assert!(matches!(
            app.dialog,
            Some(Dialog::Transfer { import: true })
        ));
        assert!(app.dialog_error.is_some());
        assert!(!app.draft.dirty());
        escape(&mut app);
        assert!(app.dialog.is_none());
        top(&mut app);
        desktop_click(&mut app, &ctx, "Import preferences", 0);
        type_transfer_path(&mut app, &ctx, &matching);
        desktop_click(&mut app, &ctx, "Load draft", 0);
        assert!(app.dialog.is_none());
        assert!(!app.draft.dirty());
        assert!(
            app.notice
                .as_ref()
                .is_some_and(|(message, error)| !*error && message.contains("already match"))
        );
        assert_eq!(std::fs::read_to_string(&source).unwrap(), saved);
        assert_eq!(
            std::fs::read_to_string(paths.config_dir.join("user.conf")).unwrap(),
            personal
        );
        assert_eq!(
            std::fs::read_to_string(paths.config_dir.join("mpv.conf")).unwrap(),
            generated
        );

        let handwritten = paths.root_dir.join("handwritten-legacy.toml");
        std::fs::write(
            &handwritten,
            "schema_version=1\n[audio]\ndefault_volume=55\n",
        )
        .unwrap();
        top(&mut app);
        desktop_click(&mut app, &ctx, "Import preferences", 0);
        type_transfer_path(&mut app, &ctx, &handwritten);
        desktop_click(&mut app, &ctx, "Load draft", 0);
        assert!(matches!(app.dialog, Some(Dialog::Review)));
        assert_eq!(
            app.draft.resolved().unwrap().effective.audio.default_volume,
            55
        );
        assert_eq!(std::fs::read_to_string(&source).unwrap(), saved);
        desktop_click(&mut app, &ctx, "Apply", 0);
        assert!(!app.draft.dirty());
        let applied = std::fs::read_to_string(&source).unwrap();
        assert!(applied.contains("schema_version = 2") && applied.contains("default_volume = 55"));
        assert_eq!(
            std::fs::read_to_string(paths.config_dir.join("user.conf")).unwrap(),
            personal
        );
        assert!(std::fs::read_dir(&paths.config_dir).unwrap().any(|entry| {
            let entry = entry.unwrap();
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("mpv.conf.saved-")
                && std::fs::read_to_string(entry.path()).unwrap() == generated
        }));
        desktop_click(&mut app, &ctx, "Dismiss", 0);
        top(&mut app);
        desktop_click(&mut app, &ctx, "Review previous preferences", 0);
        assert!(matches!(app.dialog, Some(Dialog::Review)));
        assert_eq!(
            app.draft.resolved().unwrap().effective.audio.default_volume,
            70
        );
        assert_eq!(std::fs::read_to_string(&source).unwrap(), applied);
        desktop_click(&mut app, &ctx, "Keep editing", 0);
        desktop_click(&mut app, &ctx, "Discard", 0);
        assert!(matches!(app.dialog, Some(Dialog::Discard)));
        desktop_click(&mut app, &ctx, "Discard", 0);
        assert!(!app.draft.dirty());
        assert_eq!(
            app.draft.resolved().unwrap().effective.audio.default_volume,
            55
        );
        assert_eq!(std::fs::read_to_string(&source).unwrap(), applied);
    }

    #[test]
    fn bundled_face_resolution_requires_exact_weight_postscript_and_source() {
        let path = std::path::PathBuf::from("fonts/Inter-Medium.ttf");
        let expected = &BUNDLED_PREVIEW_FACES[0];
        let mut face = fontdb::FaceInfo {
            id: fontdb::ID::dummy(),
            source: fontdb::Source::File(path.clone()),
            index: 0,
            families: vec![("Inter".into(), fontdb::Language::English_UnitedStates)],
            post_script_name: "Inter-Medium".into(),
            style: fontdb::Style::Normal,
            weight: fontdb::Weight::MEDIUM,
            stretch: fontdb::Stretch::Normal,
            monospaced: false,
        };
        assert!(matches_bundled_face(&face, &path, expected));
        face.weight = fontdb::Weight::NORMAL;
        assert!(!matches_bundled_face(&face, &path, expected));
        face.weight = fontdb::Weight::MEDIUM;
        face.post_script_name = "Inter-Regular".into();
        assert!(!matches_bundled_face(&face, &path, expected));
        face.post_script_name = "Inter-Medium".into();
        face.source = fontdb::Source::File("system/Inter-Medium.ttf".into());
        assert!(!matches_bundled_face(&face, &path, expected));
        assert!(!modernz_icon_face(&face));
        face.post_script_name = "modernz-icons".into();
        face.families = vec![(
            "modernz-icons".into(),
            fontdb::Language::English_UnitedStates,
        )];
        assert!(modernz_icon_face(&face));
        face.families = vec![(
            "Some other font".into(),
            fontdb::Language::English_UnitedStates,
        )];
        assert!(!modernz_icon_face(&face));
    }

    #[test]
    fn native_bundled_subtitle_preview_uses_medium_faces_not_fallback() {
        let (paths, _cleanup) = native_test_paths("subtitle-font-identity", "schema_version=2\n");
        let Some(font_dir) = std::env::var_os("NEON_PINNED_FONTS") else {
            assert!(
                !cfg!(target_os = "linux") || std::env::var_os("CI").is_none(),
                "Linux CI must prepare the checksum-pinned text and icon fonts"
            );
            let (_, mut app) = native_config_app(&paths);
            app.load_fonts();
            let db = app.font_db.as_ref().unwrap();
            assert!(bundled_preview_id(db, &paths, "Inter Medium").is_none());
            assert!(bundled_preview_id(db, &paths, "JetBrains Mono Medium").is_none());
            return;
        };
        let font_dir = std::path::Path::new(&font_dir);
        for name in [
            "Inter-Medium.ttf",
            "JetBrainsMono-Medium.ttf",
            "modernz-icons.ttf",
        ] {
            let source = font_dir.join(name);
            if name == "modernz-icons.ttf" && !source.exists() {
                continue;
            }
            std::fs::copy(source, paths.config_dir.join("fonts").join(name)).unwrap();
        }
        let icon_path = paths.config_dir.join("fonts/modernz-icons.ttf");
        if icon_path.is_file() {
            let mut raw = fontdb::Database::new();
            raw.load_font_file(&icon_path).unwrap();
            assert!(raw.faces().any(modernz_icon_face));
        }
        let (ctx, mut app) = native_config_app(&paths);
        app.navigate(Page::Subtitles);
        desktop_frame(&mut app, &ctx, vec![]);
        desktop_frame(&mut app, &ctx, vec![]);
        assert!(
            app.font_names.iter().any(|name| name == "Inter Medium"),
            "installed Inter Medium missing from picker"
        );
        assert!(
            app.font_names
                .iter()
                .any(|name| name == "JetBrains Mono Medium"),
            "installed JetBrains Mono Medium missing from picker"
        );
        assert!(app.font_names.iter().any(|name| name == "Inter SemiBold"));
        assert!(
            !app.font_names
                .iter()
                .any(|name| name.eq_ignore_ascii_case("modernz-icons")),
            "ModernZ icon-only font should not be a subtitle candidate"
        );
        let assert_preview = |app: &mut App, name: &str, filename: &str| {
            desktop_frame(app, &ctx, vec![]);
            desktop_frame(app, &ctx, vec![]);
            assert_eq!(
                app.preview_font.as_deref(),
                Some(name),
                "preview must resolve installed face rather than fallback"
            );
            let expected = std::fs::read(font_dir.join(filename)).unwrap();
            ctx.fonts_mut(|fonts| {
                let actual = fonts
                    .definitions()
                    .font_data
                    .get("subtitle-preview")
                    .unwrap();
                assert_eq!(
                    actual.font.as_ref(),
                    expected.as_slice(),
                    "wrong face bytes"
                );
                assert!(fonts.has_glyphs(
                    &egui::FontId::new(22.0, egui::FontFamily::Name("subtitle-preview".into())),
                    "A little closer to the stars."
                ));
            });
        };
        assert_preview(&mut app, "Inter Medium", "Inter-Medium.ttf");
        app.search = "fallback font".into();
        desktop_click(&mut app, &ctx, "Inter Medium", 0);
        assert!(matches!(app.dialog, Some(Dialog::Font)));
        desktop_frame(
            &mut app,
            &ctx,
            vec![egui::Event::Text("JetBrains Mono Medium".into())],
        );
        assert_eq!(app.font_input, "JetBrains Mono Medium");
        desktop_click(&mut app, &ctx, "JetBrains Mono Medium", 0);
        desktop_click(&mut app, &ctx, "Use font", 0);
        assert!(app.dialog.is_none());
        app.navigate(Page::Subtitles);
        assert_preview(
            &mut app,
            "JetBrains Mono Medium",
            "JetBrainsMono-Medium.ttf",
        );
        app.edit("subtitles.font", Some("\"Inter\""));
        desktop_frame(&mut app, &ctx, vec![]);
        desktop_frame(&mut app, &ctx, vec![]);
        assert_eq!(app.preview_font.as_deref(), Some("Inter"));
        assert_eq!(
            std::fs::read_to_string(paths.neon_toml_path()).unwrap(),
            "schema_version=2\n"
        );
    }

    #[test]
    fn native_error_text_has_contrast_and_settled_modal_surface_is_opaque() {
        fn luminance(color: Color32) -> f64 {
            [color.r(), color.g(), color.b()]
                .into_iter()
                .zip([0.2126, 0.7152, 0.0722])
                .map(|(value, weight)| {
                    let x = f64::from(value) / 255.0;
                    weight
                        * if x <= 0.04045 {
                            x / 12.92
                        } else {
                            ((x + 0.055) / 1.055).powf(2.4)
                        }
                })
                .sum()
        }
        fn contrast(a: Color32, b: Color32) -> f64 {
            let (a, b) = (luminance(a), luminance(b));
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        }
        fn opaque_dialog(shape: &egui::Shape, fill: Color32) -> bool {
            match shape {
                egui::Shape::Rect(rect) => {
                    rect.fill == fill
                        && rect.fill.a() == 255
                        && (380.0..500.0).contains(&rect.rect.width())
                        && rect.rect.height() > 100.0
                }
                egui::Shape::Vec(shapes) => shapes.iter().any(|shape| opaque_dialog(shape, fill)),
                _ => false,
            }
        }
        let (paths, _cleanup) = native_test_paths("error-contrast", "schema_version=2\n");
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            let (ctx, mut app) = native_config_app(&paths);
            ctx.set_theme(theme);
            desktop_frame(&mut app, &ctx, vec![]);
            app.open_dialog(Dialog::Generated(settings::ConfigFile::Mpv));
            let mut out = desktop_frame(&mut app, &ctx, vec![]);
            for _ in 0..40 {
                out = desktop_frame(&mut app, &ctx, vec![]);
            }
            let style = ctx.style();
            let visuals = &style.visuals;
            assert!(
                out.shapes
                    .iter()
                    .any(|shape| opaque_dialog(&shape.shape, visuals.window_fill)),
                "settled {theme:?} modal must have opaque surface"
            );
            for background in [visuals.panel_fill, visuals.window_fill] {
                let ratio = contrast(visuals.error_fg_color, background);
                assert!(
                    ratio >= 6.0,
                    "{theme:?} error text contrast {ratio:.2} is too low"
                );
            }
        }
    }

    #[test]
    fn font_and_transfer_modal_inputs_center_hint_and_typed_text() {
        fn text_shape<'a>(
            shape: &'a egui::Shape,
            value: &str,
        ) -> Option<&'a egui::epaint::TextShape> {
            match shape {
                egui::Shape::Text(text) if text.galley.text() == value => Some(text),
                egui::Shape::Vec(shapes) => {
                    shapes.iter().find_map(|shape| text_shape(shape, value))
                }
                _ => None,
            }
        }
        let (paths, _cleanup) = native_test_paths("modal-baseline", "schema_version=2\n");
        for scale in [1.0, 1.25, 1.5] {
            for (dialog, hint) in [
                (Dialog::Font, "Search or enter a font family"),
                (
                    Dialog::Transfer { import: true },
                    "Path to preferences.toml",
                ),
            ] {
                let ctx = egui::Context::default();
                style(&ctx);
                let mut app = App::new(
                    settings::Draft::open(&paths).unwrap(),
                    Page::Configuration,
                    &ctx,
                );
                app.checking = None;
                app.open_dialog(dialog);
                let mut tick = 0.0;
                let mut frame = |app: &mut App, events| {
                    let mut input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(560.0, 440.0),
                        )),
                        time: Some(tick),
                        events,
                        ..Default::default()
                    };
                    tick += 0.1;
                    input
                        .viewports
                        .get_mut(&egui::ViewportId::ROOT)
                        .unwrap()
                        .native_pixels_per_point = Some(scale);
                    ctx.run(input, |ctx| app.render(ctx))
                };
                for _ in 0..6 {
                    frame(&mut app, vec![]);
                }
                let empty = frame(&mut app, vec![]);
                let field = clip(&ctx, "modal-input");
                let label = empty
                    .shapes
                    .iter()
                    .find_map(|s| text_shape(&s.shape, hint))
                    .unwrap();
                assert!(
                    (label.pos.y + label.galley.rect.center().y - (field.center().y - 1.0)).abs()
                        <= 1.0 / scale,
                    "{hint} is not centered at {scale}: field {field:?}, glyph {}",
                    label.pos.y + label.galley.rect.center().y
                );
                let pos = field.center();
                for pressed in [true, false] {
                    frame(
                        &mut app,
                        vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                    );
                }
                let id = ctx
                    .data(|data| data.get_temp::<egui::Id>(egui::Id::new("modal-input-id")))
                    .unwrap();
                assert!(
                    ctx.memory(|memory| memory.has_focus(id)),
                    "{hint} did not focus on click at {scale}"
                );
                frame(&mut app, vec![egui::Event::Text("Example input".into())]);
                let typed = frame(&mut app, vec![]);
                let typed_field = clip(&ctx, "modal-input");
                let text = typed
                    .shapes
                    .iter()
                    .find_map(|s| text_shape(&s.shape, "Example input"))
                    .unwrap();
                assert!(
                    (text.pos.y + text.galley.rect.center().y - (typed_field.center().y - 1.0))
                        .abs()
                        <= 1.0 / scale,
                    "Typed modal input is not centered at {scale}"
                );
                assert_eq!(
                    label.galley.job.sections[0].format.font_id,
                    text.galley.job.sections[0].format.font_id
                );
                assert!(!app.draft.dirty());
            }
        }
    }

    #[test]
    fn search_hint_and_editable_text_share_optical_baseline_and_selection() {
        fn text_shape<'a>(
            shape: &'a egui::Shape,
            value: &str,
        ) -> Option<&'a egui::epaint::TextShape> {
            match shape {
                egui::Shape::Text(text) if text.galley.text() == value => Some(text),
                egui::Shape::Vec(shapes) => {
                    shapes.iter().find_map(|shape| text_shape(shape, value))
                }
                _ => None,
            }
        }
        let (paths, _cleanup) = native_test_paths("search-baseline", "schema_version=2\n");
        for scale in [1.0, 1.25, 1.5] {
            for size in [egui::vec2(1060.0, 710.0), egui::vec2(560.0, 440.0)] {
                let ctx = egui::Context::default();
                style(&ctx);
                let mut app = App::new(
                    settings::Draft::open(&paths).unwrap(),
                    Page::Subtitles,
                    &ctx,
                );
                let mut tick = 0.0;
                let mut frame = |app: &mut App, events| {
                    let mut input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                        time: Some(tick),
                        events,
                        ..Default::default()
                    };
                    tick += 0.1;
                    input
                        .viewports
                        .get_mut(&egui::ViewportId::ROOT)
                        .unwrap()
                        .native_pixels_per_point = Some(scale);
                    ctx.run(input, |ctx| app.render(ctx))
                };
                frame(&mut app, vec![]);
                let empty = frame(&mut app, vec![]);
                let field = clip(&ctx, "settings-search-field");
                let icon = clip(&ctx, "settings-search-icon");
                let hint = empty
                    .shapes
                    .iter()
                    .find_map(|shape| text_shape(&shape.shape, "Search settings"))
                    .unwrap();
                let ink = hint.galley.mesh_bounds.translate(hint.pos.to_vec2());
                assert!(field.contains_rect(ink), "hint clipped at {scale}: {ink:?}");
                assert!(
                    (hint.pos.y + hint.galley.rect.center().y - (field.center().y - 1.0)).abs()
                        <= 1.0 / scale
                );
                assert!((icon.center().y - field.center().y).abs() <= 1.0 / scale);
                let id = ctx
                    .data(|data| data.get_temp::<egui::Id>(egui::Id::new("settings-search-id")))
                    .unwrap();
                let outer = clip(&ctx, "settings-search-frame");
                for point in [
                    icon.center(),
                    outer.left_center() + egui::vec2(2.0, 0.0),
                    outer.right_center() - egui::vec2(2.0, 0.0),
                ] {
                    ctx.memory_mut(|memory| memory.surrender_focus(id));
                    for pressed in [true, false] {
                        frame(
                            &mut app,
                            vec![
                                egui::Event::PointerMoved(point),
                                egui::Event::PointerButton {
                                    pos: point,
                                    button: egui::PointerButton::Primary,
                                    pressed,
                                    modifiers: egui::Modifiers::NONE,
                                },
                            ],
                        );
                    }
                    assert!(
                        ctx.memory(|memory| memory.has_focus(id)),
                        "field click at {point:?} must focus actual editor"
                    );
                }
                ctx.memory_mut(|memory| memory.surrender_focus(id));
                let key = |key, modifiers| {
                    vec![
                        egui::Event::Key {
                            key,
                            physical_key: None,
                            pressed: true,
                            repeat: false,
                            modifiers,
                        },
                        egui::Event::Key {
                            key,
                            physical_key: None,
                            pressed: false,
                            repeat: false,
                            modifiers,
                        },
                    ]
                };
                frame(&mut app, key(egui::Key::K, egui::Modifiers::COMMAND));
                frame(&mut app, vec![egui::Event::Text("Search settings".into())]);
                let typed = frame(&mut app, vec![]);
                assert_eq!(app.search, "Search settings");
                let text = typed
                    .shapes
                    .iter()
                    .find_map(|shape| text_shape(&shape.shape, "Search settings"))
                    .unwrap();
                assert!(
                    (text.pos.y - hint.pos.y).abs() <= 1.0 / scale,
                    "typed text jumps from hint at {scale}"
                );
                assert_eq!(
                    text.galley.job.sections[0].format.font_id,
                    hint.galley.job.sections[0].format.font_id
                );
                frame(&mut app, key(egui::Key::A, egui::Modifiers::COMMAND));
                assert!(ctx.memory(|memory| memory.has_focus(id)));
                let range = egui::TextEdit::load_state(&ctx, id)
                    .unwrap()
                    .cursor
                    .char_range()
                    .unwrap();
                assert_eq!(
                    range.primary.index.abs_diff(range.secondary.index),
                    app.search.chars().count()
                );
                // A click inside the selected text must still be delivered to
                // TextEdit itself, positioning its caret instead of an overlay.
                let point = field.left_center() + egui::vec2(14.0, 0.0);
                for pressed in [true, false] {
                    frame(
                        &mut app,
                        vec![
                            egui::Event::PointerMoved(point),
                            egui::Event::PointerButton {
                                pos: point,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                    );
                }
                let caret = egui::TextEdit::load_state(&ctx, id)
                    .unwrap()
                    .cursor
                    .char_range()
                    .unwrap();
                assert_eq!(caret.primary.index, caret.secondary.index);
                assert!(caret.primary.index < app.search.chars().count());
                frame(&mut app, key(egui::Key::Escape, egui::Modifiers::NONE));
                assert!(app.search.is_empty());
                assert!(!app.draft.dirty());
            }
        }
    }

    #[test]
    fn preference_groups_cover_all_non_device_descriptors_once() {
        let mut grouped = std::collections::BTreeSet::new();
        for page in Page::ALL {
            for (_, keys) in page.groups() {
                for key in *keys {
                    assert!(grouped.insert(*key), "duplicate setting {key}");
                    assert_eq!(Page::for_key(key).name(), page.name());
                    assert!(
                        SETTINGS_DESCRIPTORS
                            .iter()
                            .any(|d| d.key == *key && d.scope != "device")
                    );
                }
            }
        }
        let expected = SETTINGS_DESCRIPTORS
            .iter()
            .filter(|desc| desc.scope != "device")
            .map(|desc| desc.key)
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(grouped, expected);
    }

    #[test]
    fn all_preferences_and_dialogs_render_at_desktop_and_minimum_size() {
        let root =
            std::env::temp_dir().join(format!("neon-settings-render-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = InstallPaths::resolve(Some(&root));
        let _cleanup = crate::Cleanup(root);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(paths.neon_toml_path(), "schema_version = 2\n").unwrap();
        let draft = settings::Draft::open(&paths).unwrap();
        let ctx = egui::Context::default();
        style(&ctx);
        let mut app = App::new(draft, Page::Playback, &ctx);
        let frame = |app: &mut App, size: [f32; 2]| {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(size[0], size[1]),
                    )),
                    ..Default::default()
                },
                |ctx| app.render(ctx),
            );
            assert!(!output.shapes.is_empty());
        };
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            ctx.set_theme(theme);
            for page in Page::ALL {
                app.navigate(page);
                frame(&mut app, [920.0, 650.0]);
                frame(&mut app, [560.0, 440.0]);
            }
        }
        app.draft.edit("hardware.tier", Some("\"high\"")).unwrap();
        app.dialog = Some(Dialog::Review);
        frame(&mut app, [560.0, 440.0]);
        app.dialog = Some(Dialog::Generated(settings::ConfigFile::Mpv));
        frame(&mut app, [560.0, 440.0]);
        app.dialog = Some(Dialog::Transfer { import: true });
        frame(&mut app, [560.0, 440.0]);
        app.dialog = Some(Dialog::Transfer { import: false });
        frame(&mut app, [560.0, 440.0]);
        app.dialog = None;
        app.language = Some(LanguageEdit {
            key: "audio.alang".into(),
            codes: vec!["en".into()],
            query: String::new(),
        });
        frame(&mut app, [560.0, 440.0]);
        assert_eq!(
            std::fs::read_to_string(paths.neon_toml_path()).unwrap(),
            "schema_version = 2\n"
        );
    }

    // Long-running, seeded interaction replay. Keep it opt-in for the regular
    // unit suite; the stress runner selects it explicitly.
    #[test]
    #[ignore = "seeded settings stress; run explicitly"]
    fn settings_seeded_stress() {
        let initial_seed = std::env::var("NEON_SETTINGS_STRESS_SEED")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(20261228);
        let iterations = std::env::var("NEON_SETTINGS_STRESS_ITERATIONS")
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(32)
            .clamp(1, 512);
        let mut state = initial_seed;
        let mut next = || {
            // Fixed LCG (rather than a library RNG whose sequences can change).
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            state
        };
        let (paths, _cleanup) = native_test_paths("seeded-stress", "schema_version=2\n");
        let source = paths.neon_toml_path();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        style(&ctx);
        let mut app = App::new(settings::Draft::open(&paths).unwrap(), Page::Picture, &ctx);
        let render = |app: &mut App, size, scale, events| {
            let mut raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                events,
                ..Default::default()
            };
            raw.viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(scale);
            let out = ctx.run(raw, |ctx| app.render(ctx));
            assert!(!out.shapes.is_empty(), "settings frame was empty");
            out
        };
        let inputs = |app: &mut App, size, scale, key, modifiers| {
            for pressed in [true, false] {
                render(
                    app,
                    size,
                    scale,
                    vec![egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers,
                    }],
                );
            }
        };
        let pages = Page::ALL;
        let queries = [
            "subtitle Bengali",
            "mpv.conf",
            "quality shader",
            "日本語",
            "বাংলা",
            "עברית",
            "x-no-such-preference",
        ];
        let sizes = [
            egui::vec2(560.0, 440.0),
            egui::vec2(680.0, 440.0),
            egui::vec2(1060.0, 710.0),
            egui::vec2(1480.0, 900.0),
        ];
        let mut expected = std::fs::read(&source).unwrap();
        let mut language_moves = 0usize;
        let mut reviewed = 0usize;
        for step in 0..iterations {
            let detail = format!("seed {initial_seed}, iteration {step}");
            let size = sizes[(next() >> 32) as usize % sizes.len()];
            let scale = [1.0, 1.25, 1.5][(next() >> 32) as usize % 3];
            app.navigate(pages[(next() >> 32) as usize % pages.len()]);
            ctx.set_theme(if next() & 1 == 0 {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            });
            render(&mut app, size, scale, vec![]);
            render(&mut app, size, scale, vec![]);
            inputs(
                &mut app,
                size,
                scale,
                egui::Key::K,
                egui::Modifiers::COMMAND,
            );
            let query = if step % 8 == 0 {
                "বাংলা 日本語 עברית ".repeat(64)
            } else {
                queries[(next() >> 32) as usize % queries.len()].to_owned()
            };
            render(
                &mut app,
                size,
                scale,
                vec![egui::Event::Text(query.clone())],
            );
            assert_eq!(app.search, query, "{detail}: search text");
            inputs(
                &mut app,
                size,
                scale,
                egui::Key::Escape,
                egui::Modifiers::NONE,
            );
            assert!(
                app.search.is_empty(),
                "{detail}: Escape did not clear search"
            );
            assert_eq!(
                std::fs::read(&source).unwrap(),
                expected,
                "{detail}: search wrote preferences"
            );

            if step % 4 == 0 {
                app.navigate(Page::Sound);
                let mut codes: Vec<String> = [
                    "en", "ja", "bn", "ko", "hi", "es", "fr", "ar", "he", "zh", "nn", "de",
                ]
                .into_iter()
                .map(str::to_owned)
                .collect();
                for i in (1..codes.len()).rev() {
                    let j = (next() >> 32) as usize % (i + 1);
                    codes.swap(i, j);
                }
                app.language = Some(LanguageEdit {
                    key: "audio.alang".into(),
                    codes: codes.clone(),
                    query: String::new(),
                });
                app.focus_picker = true;
                // Keep modality and keyboard targeting deterministic while the
                // rest of the replay churns viewport sizes and theme.
                let size = egui::vec2(560.0, 440.0);
                render(&mut app, size, 1.0, vec![]);
                render(&mut app, size, 1.0, vec![]);
                let mut up = false;
                for _ in 0..6 {
                    inputs(&mut app, size, 1.0, egui::Key::Tab, egui::Modifiers::SHIFT);
                    let tree = render(&mut app, size, 1.0, vec![])
                        .platform_output
                        .accesskit_update
                        .unwrap();
                    if tree
                        .nodes
                        .iter()
                        .any(|(id, node)| *id == tree.focus && node.label() == Some("Up"))
                    {
                        up = true;
                        break;
                    }
                }
                assert!(up, "{detail}: no preferred-language Up action focused");
                let moves = 1 + ((next() >> 32) as usize % 11);
                for j in 0..moves {
                    inputs(&mut app, size, 1.0, egui::Key::Enter, egui::Modifiers::NONE);
                    for _ in 0..3 {
                        render(&mut app, size, 1.0, vec![]);
                    }
                    let index = codes.len() - 1 - j;
                    codes.swap(index, index - 1);
                    assert_eq!(
                        app.language.as_ref().unwrap().codes,
                        codes,
                        "{detail}: reorder changed the wrong language at move {j}"
                    );
                    language_moves += 1;
                }
                if moves == 11 {
                    inputs(&mut app, size, 1.0, egui::Key::Enter, egui::Modifiers::NONE);
                    assert_eq!(
                        app.language.as_ref().unwrap().codes,
                        codes,
                        "{detail}: Up at boundary moved another language"
                    );
                }
                inputs(
                    &mut app,
                    size,
                    1.0,
                    egui::Key::Escape,
                    egui::Modifiers::NONE,
                );
                assert!(app.language.is_none(), "{detail}: modal did not cancel");
            } else if step % 4 == 1 {
                app.open_dialog(Dialog::Font);
                app.font_input = "Noto Sans Bengali".into();
                app.focus_picker = true;
                render(&mut app, size, scale, vec![]);
                render(&mut app, size, scale, vec![]);
                inputs(
                    &mut app,
                    size,
                    scale,
                    egui::Key::A,
                    egui::Modifiers::COMMAND,
                );
                render(
                    &mut app,
                    size,
                    scale,
                    vec![egui::Event::Text("日本語 বাংলা".into())],
                );
                assert_eq!(
                    app.font_input, "日本語 বাংলা",
                    "{detail}: font editor lost input"
                );
                inputs(
                    &mut app,
                    size,
                    scale,
                    egui::Key::Escape,
                    egui::Modifiers::NONE,
                );
                assert!(app.dialog.is_none(), "{detail}: font modal did not cancel");
            } else if step % 4 == 2 {
                // Stage a draft, try to apply against external changes, then
                // rebase and explicitly apply. The external revision must win
                // until the user performs a successful Apply.
                app.navigate(Page::Sound);
                for _ in 0..2 {
                    render(&mut app, egui::vec2(1060.0, 710.0), 1.0, vec![]);
                }
                let old = app.draft.resolved().unwrap().effective.audio.default_volume;
                let new = (old + 17) % 101;
                app.draft
                    .edit("audio.default_volume", Some(&new.to_string()))
                    .unwrap();
                desktop_click(&mut app, &ctx, "Review", 0);
                assert!(
                    matches!(app.dialog, Some(Dialog::Review)),
                    "{detail}: review didn't open"
                );
                expected.extend_from_slice(format!("\n# external revision {step}\n").as_bytes());
                std::fs::write(&source, &expected).unwrap();
                desktop_click(&mut app, &ctx, "Apply", 0);
                assert!(
                    matches!(app.dialog, Some(Dialog::Review)) && app.dialog_error.is_some(),
                    "{detail}: conflicting Apply accepted"
                );
                assert_eq!(
                    std::fs::read(&source).unwrap(),
                    expected,
                    "{detail}: conflicting Apply overwrote file"
                );
                desktop_click(&mut app, &ctx, "Keep editing", 0);
                desktop_click(&mut app, &ctx, "Reload files", 0);
                assert!(
                    app.draft.dirty() && !app.draft.external_change().unwrap(),
                    "{detail}: reload lost draft"
                );
                desktop_click(&mut app, &ctx, "Apply", 0);
                assert!(
                    !app.draft.dirty(),
                    "{detail}: rebased Apply failed {:?}",
                    app.notice
                );
                expected = std::fs::read(&source).unwrap();
                assert_eq!(
                    settings::Draft::open(&paths)
                        .unwrap()
                        .resolved()
                        .unwrap()
                        .effective
                        .audio
                        .default_volume,
                    new
                );
                reviewed += 1;
            } else {
                app.navigate(Page::Picture);
                for _ in 0..2 {
                    render(&mut app, egui::vec2(1060.0, 710.0), 1.0, vec![]);
                }
                app.draft.edit("video.smooth_pans", Some("true")).unwrap();
                desktop_click(&mut app, &ctx, "Discard", 0);
                assert!(
                    matches!(app.dialog, Some(Dialog::Discard)),
                    "{detail}: discard confirmation missing"
                );
                desktop_click(&mut app, &ctx, "Discard", 0);
                assert!(!app.draft.dirty(), "{detail}: discard failed");
            }
            assert!(
                !app.draft.dirty(),
                "{detail}: cancelled modal changed draft"
            );
            assert_eq!(
                std::fs::read(&source).unwrap(),
                expected,
                "{detail}: unapproved source mutation"
            );
        }
        eprintln!(
            "settings stress seed {initial_seed}: {iterations} cycles, {language_moves} language moves, {reviewed} conflict/reload/apply round trips"
        );
    }

    #[test]
    fn first_section_replaces_duplicate_page_title_and_aligns_reload() {
        let (paths, _cleanup) = native_test_paths("section-heading", "schema_version=2\n");
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        style(&ctx);
        let mut app = App::new(settings::Draft::open(&paths).unwrap(), Page::Picture, &ctx);
        app.checking = None;
        for size in [egui::vec2(1060.0, 710.0), egui::vec2(560.0, 440.0)] {
            app.navigate(Page::Picture);
            frame_at(&mut app, &ctx, size, vec![]);
            let out = frame_at(&mut app, &ctx, size, vec![]);
            let row = clip(&ctx, "first-section-rect");
            let reload = target(
                &out,
                "Reload files",
                egui::accesskit::Role::Button,
                0,
                false,
                size,
            );
            assert!(clip(&ctx, "settings-content-clip").contains_rect(reload));
            assert!((row.right() - reload.right()).abs() <= 1.0);
            assert!((row.center().y - reload.center().y).abs() <= 1.0);
            let tier = clip(&ctx, "quality-segment-rect");
            assert!(
                (tier.right() - reload.right()).abs() <= 1.0,
                "Quality selector must share the header right edge: {tier:?}, {reload:?}"
            );
            let mode = out
                .platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .nodes
                .iter()
                .find_map(|(_, node)| {
                    (node.role() == egui::accesskit::Role::ComboBox
                        && node.value() == Some("Automatic"))
                    .then(|| node.bounds())
                    .flatten()
                    .map(target_rect)
                })
                .expect("Picture mode control");
            assert!(
                (mode.right() - reload.right()).abs() <= 1.0,
                "Header and preference controls must share a right edge: {reload:?}, {mode:?}"
            );
            assert!(
                out.shapes
                    .iter()
                    .any(|s| contains_text(&s.shape, "Rendering"))
            );
            assert!(!out.shapes.iter().any(|s| match &s.shape {
                egui::Shape::Text(t) =>
                    t.galley.text() == "Picture"
                        && s.clip_rect.contains(t.pos)
                        && clip(&ctx, "settings-content-clip").contains(t.pos),
                _ => false,
            }));
            app.navigate(Page::About);
            frame_at(&mut app, &ctx, size, vec![]);
            let out = frame_at(&mut app, &ctx, size, vec![]);
            assert!(out.shapes.iter().any(|s| contains_text(&s.shape, "Neon")));
            assert!(
                !out.platform_output
                    .accesskit_update
                    .unwrap()
                    .nodes
                    .iter()
                    .any(|(_, node)| node.label() == Some("Reload files"))
            );
        }
    }

    #[test]
    fn search_finds_the_actual_draft_font_and_language_values() {
        let (paths, _cleanup) = native_test_paths("search-effective", "schema_version=2\n");
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        style(&ctx);
        let mut app = App::new(
            settings::Draft::open(&paths).unwrap(),
            Page::Subtitles,
            &ctx,
        );
        app.checking = None;
        app.draft
            .edit("subtitles.font", Some("\"Noto Sans Bengali\""))
            .unwrap();
        app.draft
            .edit("subtitles.slang", Some("[\"ja\",\"bn\"]"))
            .unwrap();
        for (query, expected) in [
            ("font noto sans bengali", "Fallback font"),
            ("subtitle bengali", "Subtitle languages"),
        ] {
            app.search = query.into();
            frame(&mut app, &ctx, vec![]);
            let out = frame(&mut app, &ctx, vec![]);
            assert!(
                out.shapes.iter().any(|s| contains_text(&s.shape, expected)),
                "Query {query:?} must find {expected}"
            );
        }
        assert!(app.draft.dirty());
        assert_eq!(
            std::fs::read_to_string(paths.neon_toml_path()).unwrap(),
            "schema_version=2\n"
        );
    }

    #[test]
    fn projection_help_is_accessible_searchable_and_non_mutating() {
        let (paths, _cleanup) = native_test_paths("projection-help", "schema_version=2\n");
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        style(&ctx);
        let mut app = App::new(settings::Draft::open(&paths).unwrap(), Page::Picture, &ctx);
        app.checking = None;
        frame(&mut app, &ctx, vec![]);
        click(&mut app, &ctx, "About Picture mode", false);
        let out = frame(&mut app, &ctx, vec![]);
        assert!(egui::Popup::is_any_open(&ctx));
        assert!(
            out.shapes
                .iter()
                .any(|s| contains_text(&s.shape, "Purist uses conventional scaling"))
        );
        key(&mut app, &ctx, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(!egui::Popup::is_any_open(&ctx));
        assert!(!app.draft.dirty());
        app.search = "conventional scaling".into();
        let out = frame(&mut app, &ctx, vec![]);
        assert!(
            out.shapes
                .iter()
                .any(|s| contains_text(&s.shape, "Picture mode"))
        );
        assert!(out.shapes.iter().any(|s| contains_text(
            &s.shape,
            "Preferences take effect when you reopen the player."
        )));
        assert_eq!(
            std::fs::read_to_string(paths.neon_toml_path()).unwrap(),
            "schema_version=2\n"
        );
    }

    #[test]
    fn picture_popup_closes_when_scroll_moves_its_anchor_offscreen() {
        let saved = "schema_version=2\n[video]\nsmooth_pans=false\nicc_auto=false\ndeband_mode=\"off\"\n[hardware]\nbattery_guard=false\ndrop_governor=true\n";
        let (paths, _cleanup) = native_test_paths("popup-clip", saved);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        style(&ctx);
        let mut app = App::new(settings::Draft::open(&paths).unwrap(), Page::Picture, &ctx);
        app.show_sources = true;
        app.notice = Some(("Settings changed on disk. Reload files to review external changes before saving preferences.".to_owned(), true));
        let mut clock = 0.0;
        let mut frame = |app: &mut App, events| {
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(560.0, 440.0),
                )),
                time: Some(clock),
                events,
                ..Default::default()
            };
            clock += 0.2;
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(1.5);
            ctx.run(input, |ctx| app.render(ctx))
        };
        let combo = |out: &egui::FullOutput| {
            out.platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .nodes
                .iter()
                .find_map(|(_, node)| {
                    (node.role() == egui::accesskit::Role::ComboBox
                        && node.value() == Some("Automatic"))
                    .then(|| node.bounds())
                    .flatten()
                })
                .unwrap()
        };
        let pos = |b: egui::accesskit::Rect| {
            egui::pos2(((b.x0 + b.x1) / 2.0) as f32, ((b.y0 + b.y1) / 2.0) as f32)
        };
        let pointer = |pos, pressed| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        let popup = |out: &egui::FullOutput| {
            ["Anime", "Cinema"].iter().all(|option| {
                out.shapes
                    .iter()
                    .any(|shape| contains_text(&shape.shape, option))
            })
        };
        for _ in 0..4 {
            frame(&mut app, vec![]);
        }
        let mut out = frame(
            &mut app,
            vec![
                egui::Event::PointerMoved(clip(&ctx, "settings-content-clip").center()),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -130.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        for _ in 0..20 {
            out = frame(&mut app, vec![]);
        }
        let b = combo(&out);
        assert!(
            clip(&ctx, "settings-content-clip").contains(pos(b)),
            "popup anchor not visible before pressing: {b:?}"
        );
        let p = pos(b);
        frame(&mut app, pointer(p, true));
        frame(&mut app, pointer(p, false));
        for _ in 0..4 {
            out = frame(&mut app, vec![]);
        }
        assert!(popup(&out), "visible anchor must open before scrolling");
        // Wheel over the content column away from the popup, exactly as a user
        // can do while the dropdown is open.
        let viewport = clip(&ctx, "settings-content-clip");
        frame(
            &mut app,
            vec![
                egui::Event::PointerMoved(egui::pos2(viewport.left() + 20.0, viewport.center().y)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -500.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        for _ in 0..20 {
            out = frame(&mut app, vec![]);
        }
        let last = combo(&out);
        assert!(
            pos(last).y < clip(&ctx, "settings-content-clip").top(),
            "fixture failed to move anchor above scroll viewport: {last:?}"
        );
        assert!(
            !popup(&out) && !egui::Popup::is_any_open(&ctx),
            "dropdown still visible after its anchor scrolled out of view"
        );
        assert!(!app.draft.dirty());
        frame(
            &mut app,
            vec![
                egui::Event::PointerMoved(clip(&ctx, "settings-content-clip").center()),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, 500.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        for _ in 0..20 {
            out = frame(&mut app, vec![]);
        }
        frame(
            &mut app,
            vec![
                egui::Event::PointerMoved(clip(&ctx, "settings-content-clip").center()),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -130.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        for _ in 0..20 {
            out = frame(&mut app, vec![]);
        }
        let b = combo(&out);
        assert!(
            clip(&ctx, "settings-content-clip").contains(pos(b)),
            "reopened anchor not visible"
        );
        let p = pos(b);
        frame(&mut app, pointer(p, true));
        out = frame(&mut app, pointer(p, false));
        for _ in 0..8 {
            out = frame(&mut app, vec![]);
        }
        assert!(popup(&out), "visible anchor must still open normally");
        let choice = out
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find_map(|(_, node)| {
                (node.label() == Some("Anime"))
                    .then(|| node.bounds())
                    .flatten()
            })
            .unwrap();
        let p = pos(choice);
        frame(&mut app, pointer(p, true));
        frame(&mut app, pointer(p, false));
        for _ in 0..8 {
            out = frame(&mut app, vec![]);
        }
        assert!(
            !popup(&out),
            "selecting a visible option must dismiss the menu"
        );
        assert_eq!(
            app.draft.resolved().unwrap().effective.video.shader_mode,
            neon_core::config::ShaderMode::Anime
        );
        assert_eq!(app.draft.changes().unwrap().len(), 1);
        assert_eq!(
            std::fs::read_to_string(paths.neon_toml_path()).unwrap(),
            saved
        );
    }
}
