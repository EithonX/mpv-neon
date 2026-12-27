use crate::{InstallPaths, check, provision, settings, setup};
use clap::ValueEnum;
use eframe::egui::{self, Color32, RichText};
use neon_core::config::sparse::{
    SETTINGS_DESCRIPTORS, SettingDescriptor, SettingSource, SettingTrace,
};
use serde_json::Value;
use std::sync::mpsc::{self, Receiver};

#[derive(Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum Page {
    #[default]
    Playback,
    Picture,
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
            Self::Sound => "Sound",
            Self::Subtitles => "Subtitles",
            Self::Controls => "Controls",
            Self::Streaming => "Streaming",
            Self::Privacy => "Privacy",
            Self::Appearance => "Appearance",
            Self::Updates => "Updates",
            Self::Configuration => "Configuration",
            Self::About => "About Neon",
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
        "hardware.battery_guard" => "Battery saver",
        "hardware.drop_governor" => "Adaptive quality",
        "video.shader_mode" => "Picture treatment",
        "video.deband_mode" => "Debanding",
        "video.smooth_pans" => "Smooth pans",
        "video.icc_auto" => "Display color profile",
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
        "cache.ram_override_mib" => "RAM cap (MiB)",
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

fn pinned(trace: &SettingTrace) -> bool {
    matches!(
        trace.source,
        SettingSource::UserPin | SettingSource::MigratedPin
    )
}

fn accent() -> Color32 {
    Color32::from_rgb(255, 130, 50)
}

fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(
        RichText::new(text)
            .strong()
            .color(Color32::from_rgb(18, 18, 20)),
    )
    .fill(accent())
    .stroke(egui::Stroke::NONE)
}

fn style(ctx: &egui::Context) {
    for theme in [egui::Theme::Dark, egui::Theme::Light] {
        ctx.style_mut_of(theme, |style| {
            let v = &mut style.visuals;
            let dark = theme == egui::Theme::Dark;
            let (base, panel, hover, line, text, muted) = if dark {
                (0x121214, 0x1a1a1e, 0x24242a, 0x2c2c34, 0xf3f3f5, 0xa3a3ad)
            } else {
                (0xffffff, 0xf5f5f7, 0xe9e9ed, 0xd7d7dc, 0x18181c, 0x62626d)
            };
            let rgb = |x: u32| Color32::from_rgb((x >> 16) as u8, (x >> 8) as u8, x as u8);
            v.panel_fill = rgb(base);
            v.window_fill = rgb(panel);
            v.extreme_bg_color = rgb(base);
            v.faint_bg_color = rgb(panel);
            v.override_text_color = Some(rgb(text));
            v.widgets.noninteractive.bg_fill = rgb(base);
            v.widgets.noninteractive.fg_stroke.color = rgb(muted);
            v.widgets.noninteractive.bg_stroke.color = rgb(line);
            for state in [
                &mut v.widgets.inactive,
                &mut v.widgets.hovered,
                &mut v.widgets.active,
                &mut v.widgets.open,
            ] {
                state.bg_fill = rgb(hover);
                state.weak_bg_fill = rgb(panel);
                state.bg_stroke = egui::Stroke::new(1.0_f32, rgb(line));
                state.fg_stroke.color = rgb(text);
                state.corner_radius = 5.into();
            }
            v.widgets.hovered.weak_bg_fill = rgb(hover);
            v.widgets.active.bg_stroke.color = accent();
            v.selection.bg_fill = rgb(hover);
            v.selection.stroke.color = accent();
            v.window_corner_radius = 8.into();
            v.menu_corner_radius = 6.into();
            v.window_stroke = egui::Stroke::new(1.0_f32, rgb(line));
            v.window_shadow = egui::epaint::Shadow::NONE;
            v.popup_shadow = egui::epaint::Shadow::NONE;
            style.spacing.item_spacing = egui::vec2(10.0, 8.0);
            style.spacing.button_padding = egui::vec2(11.0, 6.0);
            style.spacing.interact_size.y = 30.0;
            style.spacing.window_margin = 16.into();
            style.spacing.combo_width = 148.0;
        });
    }
}

fn bundled_fonts(paths: &InstallPaths) -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    for (name, filename, family) in [
        ("Inter", "Inter-Regular.ttf", egui::FontFamily::Proportional),
        (
            "JetBrains Mono",
            "JetBrainsMono-Regular.ttf",
            egui::FontFamily::Monospace,
        ),
    ] {
        let path = paths.config_dir.join("fonts").join(filename);
        if crate::atomic::validate_destination_ancestors(&paths.root_dir, &path).is_ok()
            && crate::atomic::regular_file_metadata(&path)
                .is_ok_and(|m| m.is_some_and(|m| m.len() < 8 * 1024 * 1024))
            && let Ok(bytes) = std::fs::read(&path)
        {
            let mut validation = fontdb::Database::new();
            validation.load_font_data(bytes.clone());
            if validation.faces().next().is_none() {
                continue;
            }
            fonts
                .font_data
                .insert(name.into(), egui::FontData::from_owned(bytes).into());
            fonts
                .families
                .entry(family)
                .or_default()
                .insert(0, name.into());
        }
    }
    let fallback = fonts
        .families
        .get(&egui::FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    fonts
        .families
        .insert(egui::FontFamily::Name("subtitle-preview".into()), fallback);
    fonts
}

pub fn open(paths: &InstallPaths, page: Page) -> Result<(), String> {
    let draft = settings::Draft::open(paths)?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([920.0, 650.0])
            .with_min_inner_size([560.0, 440.0])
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

struct App {
    draft: settings::Draft,
    page: Page,
    search: String,
    notice: Option<(String, bool)>,
    notice_at: std::time::Instant,
    dialog: Option<Dialog>,
    dialog_error: Option<String>,
    language: Option<LanguageEdit>,
    font_input: String,
    font_db: Option<fontdb::Database>,
    font_names: Vec<String>,
    preview_font: Option<String>,
    file: Option<(settings::ConfigFile, String)>,
    report: Option<check::Report>,
    checking: Option<Receiver<Result<CheckResult, String>>>,
    versions: Option<provision::Versions>,
    player: Option<String>,
    notice_page: usize,
    close_allowed: bool,
    transfer_path: String,
    picked_path: Option<std::path::PathBuf>,
    browse: Option<bool>,
    appearance: egui::ThemePreference,
}

impl App {
    fn new(draft: settings::Draft, page: Page, ctx: &egui::Context) -> Self {
        let mut app = Self {
            draft,
            page,
            search: String::new(),
            notice: None,
            notice_at: std::time::Instant::now(),
            dialog: None,
            dialog_error: None,
            language: None,
            font_input: String::new(),
            font_db: None,
            font_names: Vec::new(),
            preview_font: None,
            file: None,
            report: None,
            checking: None,
            versions: None,
            player: None,
            notice_page: 0,
            close_allowed: false,
            transfer_path: String::new(),
            picked_path: None,
            browse: None,
            appearance: egui::ThemePreference::System,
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
        let mut names: Vec<String> = db
            .faces()
            .flat_map(|face| face.families.iter().map(|(name, _)| name.clone()))
            .collect();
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
        let Some(id) = db.query(&fontdb::Query {
            families: &[fontdb::Family::Name(family)],
            ..Default::default()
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
        let mut fonts = bundled_fonts(&self.draft.paths);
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
        self.checking = None;
        self.report = None;
        self.versions = None;
        self.player = None;
        self.check(false, ctx);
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
        self.search.clear();
        self.file = None;
    }

    fn row(&mut self, ui: &mut egui::Ui, desc: &SettingDescriptor, trace: &SettingTrace) {
        ui.push_id(desc.key, |ui| {
            ui.horizontal_top(|ui| {
                let available = ui.available_width();
                let name = ui
                    .allocate_ui_with_layout(
                        egui::vec2((available - 178.0).max(110.0), 44.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            let name = ui.label(RichText::new(label(desc.key)).strong()).id;
                            ui.label(RichText::new(desc.summary).small().weak());
                            if pinned(trace) {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("Custom").small().color(accent()));
                                    if ui.small_button("Follow default").clicked() {
                                        self.edit(desc.key, None);
                                    }
                                });
                            }
                            name
                        },
                    )
                    .inner;
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    self.control(ui, desc, trace, name);
                });
            });
            ui.add_space(4.0);
            ui.separator();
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
                let text = if value { "On" } else { "Off" };
                if ui
                    .checkbox(&mut value, text)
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
                if ui
                    .add_sized([160.0, 30.0], egui::Button::new(summary).truncate())
                    .labelled_by(label_id)
                    .clicked()
                {
                    self.language = Some(LanguageEdit {
                        key: desc.key.into(),
                        codes,
                        query: String::new(),
                    });
                }
            }
            Ok(Value::String(value)) if desc.accepted_values.contains(" | ") => {
                egui::ComboBox::from_id_salt(desc.key)
                    .selected_text(humanize(&value))
                    .width(148.0)
                    .show_ui(ui, |ui| {
                        for option in desc.accepted_values.split(" | ") {
                            if ui
                                .selectable_label(option == value, humanize(option))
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
                    .add(egui::DragValue::new(&mut value).range(range))
                    .labelled_by(label_id)
                    .changed()
                {
                    self.edit(desc.key, Some(&value.to_string()));
                }
            }
            Ok(Value::String(value)) if desc.key == "ui.accent_color" => {
                if let Ok(raw) = u32::from_str_radix(value.trim_start_matches('#'), 16) {
                    let mut color = [(raw >> 16) as u8, (raw >> 8) as u8, raw as u8];
                    if ui
                        .color_edit_button_srgb(&mut color)
                        .labelled_by(label_id)
                        .changed()
                    {
                        let text = Value::String(format!(
                            "#{:02X}{:02X}{:02X}",
                            color[0], color[1], color[2]
                        ))
                        .to_string();
                        self.edit(desc.key, Some(&text));
                    }
                }
            }
            Ok(Value::String(value)) => {
                if ui
                    .add_sized([160.0, 30.0], egui::Button::new(&value).truncate())
                    .labelled_by(label_id)
                    .clicked()
                {
                    self.font_input = value;
                    self.open_dialog(Dialog::Font);
                }
            }
            _ => {
                ui.label("Unsupported value");
            }
        }
    }

    fn main_content(&mut self, ui: &mut egui::Ui) {
        let query = self.search.trim().to_lowercase();
        let searching = !query.is_empty();
        ui.heading(
            RichText::new(if searching {
                "Search results"
            } else {
                self.page.name()
            })
            .size(26.0),
        );
        ui.add_space(8.0);
        if !searching && self.page == Page::Configuration {
            self.configuration(ui);
            return;
        }
        if !searching && self.page == Page::About {
            self.about(ui);
            return;
        }
        if !searching && self.page == Page::Updates {
            self.release_card(ui);
        }
        let resolved = match self.draft.resolved() {
            Ok(resolved) => resolved,
            Err(e) => {
                ui.label(e);
                return;
            }
        };
        if !searching && self.page == Page::Picture {
            ui.label(format!(
                "Configured limit: {}",
                humanize(resolved.effective.effective_tier().as_str())
            ));
            if let Some(record) = self.draft.workload() {
                ui.label(
                    RichText::new(format!(
                        "Stored calibration: {} / {} · {} workload records · peak {}",
                        record.cinema.as_str(),
                        record.fast.as_str(),
                        record.additional.len() + 1,
                        record.maximum_tier().as_str()
                    ))
                    .small()
                    .weak(),
                );
                if let Some(issue) = record.matrix_issue.as_deref() {
                    ui.label(RichText::new(issue).small());
                }
            } else {
                ui.label(
                    RichText::new("No validated workload measurement. Run neon calibrate.")
                        .small()
                        .weak(),
                );
            }
            ui.separator();
        }
        let mut count = 0;
        for desc in SETTINGS_DESCRIPTORS {
            if desc.scope == "device" {
                continue;
            }
            let matches = if searching {
                format!(
                    "{} {} {} {}",
                    desc.key,
                    label(desc.key),
                    desc.summary,
                    Page::for_key(desc.key).name()
                )
                .to_lowercase()
                .contains(&query)
            } else {
                Page::for_key(desc.key) == self.page
            };
            if matches && let Some(trace) = resolved.traces.get(desc.key) {
                self.row(ui, desc, trace);
                count += 1;
            }
        }
        if searching {
            if [
                "configuration",
                "mpv.conf",
                "input.conf",
                "neon.toml",
                "user.conf",
                "user-input.conf",
            ]
            .iter()
            .any(|s| s.contains(&query))
            {
                if ui.button("Configuration files").clicked() {
                    self.navigate(Page::Configuration);
                }
                count += 1;
            }
            if ["about", "licenses", "credits", "release", "source"]
                .iter()
                .any(|s| s.contains(&query))
            {
                if ui.button("About Neon").clicked() {
                    self.navigate(Page::About);
                }
                count += 1;
            }
            if count == 0 {
                ui.label("No matching preferences.");
            }
        } else if self.page == Page::Subtitles {
            ui.add_space(8.0);
            ui.label(RichText::new("Plain-text subtitle preview").small().weak());
            let family = self.select_preview_font(ui.ctx(), &resolved.effective.subtitles.font);
            ui.label(
                RichText::new("A little closer to the stars.").font(egui::FontId::new(
                    (resolved.effective.subtitles.font_size as f32 * 0.56).clamp(12.0, 45.0),
                    family,
                )),
            );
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

    fn configuration(&mut self, ui: &mut egui::Ui) {
        use settings::ConfigFile as F;
        ui.label("Your preferences and personal mpv overrides stay with you.");
        ui.horizontal_wrapped(|ui| {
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
        let path = self.draft.paths.config_dir.display().to_string();
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&path).monospace().small());
            if ui.small_button("Copy path").clicked() {
                ui.ctx().copy_text(path);
            }
            if ui.small_button("Open folder").clicked() {
                let result = open_folder(&self.draft.paths.config_dir);
                self.result(result, "Configuration folder opened.");
            }
        });
        ui.separator();
        for (file, detail) in [
            (F::Neon, "Source preferences; compiled by Neon."),
            (F::User, "Personal mpv options, preserved across updates."),
            (
                F::UserInput,
                "Personal key bindings, preserved across updates.",
            ),
            (F::Mpv, "Generated mpv configuration."),
            (F::Input, "Generated controls."),
        ] {
            ui.push_id(file.filename(), |ui| {
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2((ui.available_width() - 130.0).max(120.0), 44.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.label(RichText::new(file.filename()).monospace());
                            ui.label(RichText::new(detail).small().weak());
                        },
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Edit").clicked() {
                            if file.generated() {
                                self.open_dialog(Dialog::Generated(file));
                            } else {
                                self.edit_file(file);
                            }
                        }
                        if ui.button("View").clicked() {
                            match self.draft.view_file(file) {
                                Ok(content) => self.file = Some((file, content)),
                                Err(e) => self.notice = Some((e, true)),
                            }
                        }
                    });
                })
            });
            ui.separator();
        }
        if let Some((file, content)) = &mut self.file {
            ui.horizontal(|ui| {
                ui.label(RichText::new(file.filename()).strong());
                if ui.button("Copy").clicked() {
                    ui.ctx().copy_text(content.clone());
                }
            });
            ui.add(
                egui::TextEdit::multiline(&mut content.as_str())
                    .code_editor()
                    .desired_width(f32::INFINITY)
                    .desired_rows(16),
            );
        }
        if ui.button("Review previous preferences").clicked() {
            let result = self.draft.undo();
            let loaded = result.is_ok();
            self.result(result, "Previous preferences loaded into the draft.");
            if loaded && self.draft.dirty() {
                self.open_dialog(Dialog::Review);
            }
        }
        ui.label(RichText::new("Personal options can be superseded by conditional profiles, launch arguments or session changes. Generated files are backed up if edited before a rebuild.").small().weak());
    }

    fn edit_file(&mut self, file: settings::ConfigFile) {
        let result = settings::file_action(
            &self.draft.paths,
            &settings::Action::Edit { file, yes: true },
        )
        .ok_or("Unsupported file".to_owned())
        .and_then(|r| r.map(|_| ()));
        self.result(result, "Editor opened. Reload to review external changes.");
    }

    fn release_card(&mut self, ui: &mut egui::Ui) {
        if let Some(report) = &self.report {
            ui.label(RichText::new(report.title()).strong().size(17.0));
            ui.label(format!(
                "{} · {}",
                report.installed.as_deref().unwrap_or("Unknown release"),
                report.channel
            ));
            if let Some(tag) = &report.available
                && report.installed.as_deref() != Some(tag.as_str())
            {
                ui.label(format!("Available: {tag}"));
            }
            if !report.managed_files_verified {
                ui.label(
                    RichText::new("Managed files need attention. Run neon doctor.")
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
            ui.label(if self.checking.is_some() {
                "Checking installation…"
            } else {
                "Installed release not yet checked."
            });
        }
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
        ui.separator();
    }

    fn about(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(38.0, 38.0), egui::Sense::hover());
            ui.painter().rect_filled(
                egui::Rect::from_center_size(rect.center(), egui::vec2(32.0, 2.0)),
                0.0,
                ui.visuals().weak_text_color(),
            );
            ui.painter().rect_filled(
                egui::Rect::from_center_size(
                    rect.center() + egui::vec2(5.0, 0.0),
                    egui::vec2(3.0, 19.0),
                ),
                1.0,
                accent(),
            );
            ui.label(RichText::new("Neon").size(35.0).strong());
        });
        ui.label("A curated mpv distribution.");
        ui.hyperlink_to("Created by EithonX", "https://github.com/EithonX");
        ui.add_space(10.0);
        self.release_card(ui);
        ui.horizontal_wrapped(|ui| {
            for (title, url) in [
                ("Source", "https://github.com/EithonX/mpv-neon"),
                (
                    "Guide",
                    "https://github.com/EithonX/mpv-neon/blob/main/docs/guide.md",
                ),
                (
                    "Report an issue",
                    "https://github.com/EithonX/mpv-neon/issues",
                ),
                (
                    "GPL-3.0-only",
                    "https://github.com/EithonX/mpv-neon/blob/main/LICENSE",
                ),
            ] {
                ui.hyperlink_to(title, url);
            }
        });
        if let Some(tag) = self.report.as_ref().and_then(|r| r.installed.as_deref()) {
            ui.hyperlink_to(
                "Installed release notes",
                format!("https://github.com/EithonX/mpv-neon/releases/tag/{tag}"),
            );
        } else {
            ui.hyperlink_to(
                "Release notes",
                "https://github.com/EithonX/mpv-neon/releases",
            );
        }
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
    }

    fn language_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut edit) = self.language.take() else {
            return;
        };
        let mut keep = true;
        let mut apply = false;
        let modal = egui::Modal::new(egui::Id::new("language_edit")).show(ctx, |ui| {
            ui.set_width(380.0_f32.min(ctx.content_rect().width() - 48.0));
            ui.heading(label(&edit.key));
            ui.label(
                RichText::new("First available language wins. Leave empty to let mpv choose.")
                    .small()
                    .weak(),
            );
            let mut remove = None;
            let mut swap = None;
            let list_height = (ctx.content_rect().height() * 0.27).clamp(70.0, 155.0);
            if edit.codes.is_empty() {
                ui.label(RichText::new("No preference set").small().weak());
            }
            egui::ScrollArea::vertical()
                .id_salt("selected_languages")
                .max_height(list_height)
                .show(ui, |ui| {
                    for (index, code) in edit.codes.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label(format!(
                                "{}. {} ({code})",
                                index + 1,
                                setup::language_name(code)
                            ));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.small_button("Remove").clicked() {
                                        remove = Some(index);
                                    }
                                    if ui
                                        .add_enabled(
                                            index + 1 < edit.codes.len(),
                                            egui::Button::new("Down").small(),
                                        )
                                        .clicked()
                                    {
                                        swap = Some((index, index + 1));
                                    }
                                    if ui
                                        .add_enabled(index > 0, egui::Button::new("Up").small())
                                        .clicked()
                                    {
                                        swap = Some((index, index - 1));
                                    }
                                },
                            );
                        });
                    }
                });
            if let Some(index) = remove {
                edit.codes.remove(index);
            }
            if let Some((a, b)) = swap {
                edit.codes.swap(a, b);
            }
            ui.separator();
            ui.add(
                egui::TextEdit::singleline(&mut edit.query)
                    .hint_text("Search languages or ISO code")
                    .desired_width(f32::INFINITY),
            );
            let search = edit.query.trim().to_ascii_lowercase();
            egui::ScrollArea::vertical()
                .id_salt("available_languages")
                .max_height(list_height)
                .show(ui, |ui| {
                    for (code, name) in setup::LANGUAGES {
                        if !edit.codes.iter().any(|s| s == code)
                            && (name.to_ascii_lowercase().contains(&search)
                                || code.contains(&search))
                            && ui
                                .add_enabled(
                                    edit.codes.len() < 12,
                                    egui::Button::new(format!("{name} ({code})")),
                                )
                                .clicked()
                        {
                            edit.codes.push((*code).into());
                            edit.query.clear();
                        }
                    }
                    if setup::valid_code(&search)
                        && !edit.codes.contains(&search)
                        && !setup::LANGUAGES.iter().any(|(c, _)| *c == search)
                        && ui
                            .add_enabled(
                                edit.codes.len() < 12,
                                egui::Button::new(format!("Add code: {search}")),
                            )
                            .clicked()
                    {
                        edit.codes.push(search);
                        edit.query.clear();
                    }
                });
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    keep = false;
                }
                if ui.add(primary("Use languages")).clicked() {
                    apply = true;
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
        let response = egui::Modal::new(egui::Id::new("settings_review")).show(ctx, |ui| {
            ui.set_width(395.0_f32.min(ctx.content_rect().width() - 48.0));
            match dialog {
                Dialog::Review => {
                    ui.heading("Review preferences");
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
                    ui.horizontal(|ui| {
                        if ui.button("Keep editing").clicked() { keep = false; }
                        if ui.add(primary("Apply")).clicked() && self.apply_in_dialog(ctx) { keep = false; }
                    });
                }
                Dialog::Close | Dialog::Discard => {
                    let close = matches!(dialog, Dialog::Close);
                    ui.heading(if close { "Unsaved preferences" } else { "Discard your draft?" });
                    ui.label("Your saved settings have not changed.");
                    if close { ui.label("Saved changes take effect when you reopen the player."); }
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Keep editing").clicked() { keep = false; }
                        if ui.button(if close { "Discard and close" } else { "Discard" }).clicked() {
                            self.draft.discard();
                            keep = false;
                            if close { self.close_allowed = true; ctx.send_viewport_cmd(egui::ViewportCommand::Close); }
                        }
                        if close && ui.add(primary("Save and close")).clicked() && self.apply_in_dialog(ctx) {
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
                    ui.add(egui::TextEdit::singleline(&mut self.font_input)
                        .hint_text("Search or enter a font family")
                        .desired_width(f32::INFINITY));
                    let query = self.font_input.to_lowercase();
                    egui::ScrollArea::vertical().max_height(190.0).show(ui, |ui| {
                        for font in &self.font_names {
                            if font.to_lowercase().contains(&query) && ui.selectable_label(*font == self.font_input, font).clicked() {
                                self.font_input.clone_from(font);
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        if ui.button("Cancel").clicked() { keep = false; }
                        if ui.add(primary("Use font")).clicked() {
                            let value = Value::String(self.font_input.trim().to_owned()).to_string();
                            match self.draft.edit("subtitles.font", Some(&value)) {
                                Ok(()) => { self.notice = None; keep = false; }
                                Err(e) => self.dialog_error = Some(e),
                            }
                        }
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
                            egui::TextEdit::singleline(&mut self.transfer_path).hint_text("Path to preferences.toml"));
                        if response.changed() { self.picked_path = None; }
                        if ui.button("Browse").clicked() { self.browse = Some(import); }
                    });
                    ui.horizontal(|ui| {
                        if ui.button("Cancel").clicked() { keep = false; }
                        let action = match (import, self.draft.dirty()) {
                            (true, true) => "Replace draft",
                            (true, false) => "Load draft",
                            (false, _) => "Export",
                        };
                        if ui.add_enabled(!self.transfer_path.trim().is_empty(), egui::Button::new(action)).clicked() {
                            let path = self.picked_path.clone().unwrap_or_else(|| std::path::PathBuf::from(self.transfer_path.trim()));
                            let result = if import { self.draft.import(&path) } else { self.draft.export(&path) };
                            if result.is_ok() {
                                keep = false;
                                self.notice = None;
                                if import && self.draft.dirty() { self.open_dialog(Dialog::Review); }
                                if !import { self.result(Ok(()), "Portable preferences exported."); }
                            } else if let Err(error) = result {
                                self.dialog_error = Some(error);
                            }
                        }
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
    fn render(&mut self, ctx: &egui::Context) {
        if let Err(error) = self.draft.refresh_calibration(std::time::Instant::now()) {
            self.result(Err(error), "");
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
        if let Some(receiver) = &self.checking {
            match receiver.try_recv() {
                Ok(Ok(result)) => {
                    self.report = Some(result.report);
                    self.versions = result.versions;
                    self.player = result.player;
                    self.checking = None;
                }
                Ok(Err(error)) => {
                    self.notice = Some((error, true));
                    self.checking = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.notice = Some(("Release check ended unexpectedly.".into(), true));
                    self.checking = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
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
                && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            {
                self.search.clear();
            }
        }
        egui::TopBottomPanel::top("header").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Neon").strong().size(20.0));
                let search = ui.add_sized(
                    [(ui.available_width() - 74.0).clamp(140.0, 350.0), 30.0],
                    egui::TextEdit::singleline(&mut self.search).hint_text(
                        if cfg!(target_os = "macos") {
                            "Search preferences…  ⌘K"
                        } else {
                            "Search preferences…  Ctrl+K"
                        },
                    ),
                );
                if self.dialog.is_none()
                    && self.language.is_none()
                    && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::K))
                {
                    search.request_focus();
                }
                if ui
                    .small_button("Reload")
                    .on_hover_text("Review external file changes")
                    .clicked()
                {
                    let result = self.draft.reload_preserving_changes();
                    if result.is_ok() {
                        self.file = None;
                        self.refresh_local(ctx);
                    }
                    self.result(
                        result,
                        "Settings reloaded. Your non-conflicting draft was kept.",
                    );
                }
            });
        });
        egui::SidePanel::left("sections")
            .resizable(false)
            .exact_width(153.0)
            .show(ctx, |ui| {
                ui.add_space(8.0);
                egui::ScrollArea::vertical()
                    .id_salt("section_navigation")
                    .max_height((ui.available_height() - 58.0).max(80.0))
                    .show(ui, |ui| {
                        for page in Page::ALL {
                            let selected = self.page == page && self.search.is_empty();
                            ui.push_id(page.name(), |ui| {
                                ui.horizontal(|ui| {
                                    let (rect, _) = ui.allocate_exact_size(
                                        egui::vec2(3.0, 24.0),
                                        egui::Sense::hover(),
                                    );
                                    if selected {
                                        ui.painter().rect_filled(rect, 1.0, accent());
                                    }
                                    if ui
                                        .add_sized(
                                            [130.0, 30.0],
                                            egui::Button::selectable(selected, page.name()),
                                        )
                                        .clicked()
                                    {
                                        self.navigate(page);
                                    }
                                });
                            });
                        }
                    });
                ui.separator();
                egui::ComboBox::from_id_salt("theme")
                    .width(130.0)
                    .selected_text(match self.appearance {
                        egui::ThemePreference::System => "System theme",
                        egui::ThemePreference::Light => "Light theme",
                        egui::ThemePreference::Dark => "Dark theme",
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
                                ctx.set_theme(theme);
                                ui.close();
                            }
                        }
                    });
            });
        if self.draft.dirty() || self.notice.is_some() {
            egui::TopBottomPanel::bottom("draft_footer").show(ctx, |ui| {
                if let Some((message, error)) = self.notice.clone() {
                    ui.horizontal_wrapped(|ui| {
                        let color = if error {
                            ui.visuals().error_fg_color
                        } else {
                            ui.visuals().weak_text_color()
                        };
                        ui.label(RichText::new(message).color(color).small());
                        if ui.small_button("Dismiss").clicked() {
                            self.notice = None;
                        }
                    });
                }
                if self.draft.dirty() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Unsaved preferences").strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add(primary("Apply")).clicked()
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
                        });
                    });
                }
            });
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .id_salt((self.page.name(), &self.search))
                .auto_shrink([false; 2])
                .show(ui, |ui| {
                    ui.add_space(10.0);
                    self.main_content(ui);
                });
        });
        self.language_dialog(ctx);
        self.dialogs(ctx);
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
    println!(
        "Neon Settings\nType a preference key, 'list', 'review', 'apply', 'reload', 'discard' or 'quit'."
    );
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
                for change in draft.changes()? {
                    println!(
                        "{}: {} → {}",
                        change.from.key,
                        change.from.explain(),
                        change.to.explain()
                    );
                }
            }
            "apply" => match draft.apply() {
                Ok(()) => println!("Preferences saved. Reopen the player to apply them."),
                Err(e) => eprintln!("{e}"),
            },
            "reload" => match draft.reload_preserving_changes() {
                Ok(()) => println!("Reloaded."),
                Err(e) => eprintln!("{e}"),
            },
            "discard" => draft.discard(),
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
    fn frame(app: &mut App, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(560.0, 440.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| app.render(ctx),
        )
    }

    fn click(app: &mut App, ctx: &egui::Context, label: &str, in_modal: bool) {
        frame(app, ctx, vec![]);
        let output = frame(app, ctx, vec![]);
        let nodes = output.platform_output.accesskit_update.unwrap().nodes;
        let bounds = nodes
            .iter()
            .filter_map(|(_, node)| {
                (node.role() == egui::accesskit::Role::Button && node.label() == Some(label))
                    .then(|| node.bounds())
                    .flatten()
            })
            .find(|bounds| !in_modal || bounds.y1 < 397.0)
            .unwrap_or_else(|| panic!("Missing visible button {label}"));
        assert!(
            bounds.x0 >= 0.0 && bounds.x1 <= 560.0 && bounds.y0 >= 0.0 && bounds.y1 <= 440.0,
            "Button {label} outside minimum window: {bounds:?}"
        );
        let pos = egui::pos2(
            ((bounds.x0 + bounds.x1) / 2.0) as f32,
            ((bounds.y0 + bounds.y1) / 2.0) as f32,
        );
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
            quality_profile: "Balanced".into(),
            quality_profile_source: "test",
            remote_error: None,
        });
        click(&mut app, &ctx, "Build information", false);
        let output = frame(&mut app, &ctx, vec![]);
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
            additional: Vec::new(),
            matrix_issue: None,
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
                .any(|s| contains_text(&s.shape, "Stored calibration: high / balanced"))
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
        assert!(
            output
                .shapes
                .iter()
                .any(|s| contains_text(&s.shape, "Configured limit: Balanced"))
        );
        assert!(
            !output
                .shapes
                .iter()
                .any(|s| contains_text(&s.shape, "Stored calibration: high"))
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
        click(&mut app, &ctx, "Reload", false);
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
        assert!(old_sender.send(Err("stale response".into())).is_err());
        let committed = std::fs::read_to_string(&source).unwrap();
        assert!(
            committed.contains("high") && committed.contains("default_volume = 35"),
            "{committed}"
        );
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
}
