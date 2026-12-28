use super::Page;
use crate::InstallPaths;
use eframe::egui::{self, Color32, RichText};

pub(super) fn accent() -> Color32 {
    Color32::from_rgb(255, 140, 72)
}

pub(super) fn primary<'a>(ui: &egui::Ui, text: &'a str) -> egui::Button<'a> {
    let (foreground, fill) = if ui.visuals().dark_mode {
        (
            Color32::from_rgb(22, 23, 25),
            Color32::from_rgb(238, 238, 240),
        )
    } else {
        (
            Color32::from_rgb(248, 248, 249),
            Color32::from_rgb(34, 36, 38),
        )
    };
    egui::Button::new(RichText::new(text).strong().color(foreground)).fill(fill)
}

pub(super) fn style(ctx: &egui::Context) {
    for theme in [egui::Theme::Dark, egui::Theme::Light] {
        ctx.style_mut_of(theme, |style| {
            let v = &mut style.visuals;
            let dark = theme == egui::Theme::Dark;
            let (base, rail, field, hover, line, text, muted) = if dark {
                (
                    0x151617, 0x121314, 0x252627, 0x303132, 0x313335, 0xf1f1ef, 0xa6aaad,
                )
            } else {
                (
                    0xfafafa, 0xf1f2f2, 0xedeef0, 0xe2e4e5, 0xd2d5d6, 0x202224, 0x555c60,
                )
            };
            let rgb = |x: u32| Color32::from_rgb((x >> 16) as u8, (x >> 8) as u8, x as u8);
            v.panel_fill = rgb(base);
            v.window_fill = rgb(if dark { 0x202224 } else { 0xffffff });
            v.extreme_bg_color = rgb(field);
            v.faint_bg_color = rgb(rail);
            v.override_text_color = Some(rgb(text));
            v.text_cursor.stroke.color = rgb(text);
            v.weak_text_color = Some(rgb(muted));
            v.error_fg_color = rgb(if dark { 0xf38c88 } else { 0xb42318 });
            v.warn_fg_color = rgb(if dark { 0xffb484 } else { 0x8b461f });
            v.hyperlink_color = rgb(text);
            v.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, rgb(muted));
            v.widgets.noninteractive.bg_fill = rgb(base);
            v.widgets.noninteractive.fg_stroke.color = rgb(muted);
            v.widgets.noninteractive.bg_stroke.color = rgb(line);
            for state in [
                &mut v.widgets.inactive,
                &mut v.widgets.hovered,
                &mut v.widgets.active,
                &mut v.widgets.open,
            ] {
                state.bg_fill = rgb(field);
                state.weak_bg_fill = rgb(field);
                state.bg_stroke = egui::Stroke::new(1.0_f32, rgb(line));
                state.fg_stroke.color = rgb(text);
                state.corner_radius = 5.into();
            }
            v.widgets.hovered.weak_bg_fill = rgb(hover);
            v.widgets.hovered.bg_fill = rgb(hover);
            v.widgets.active.weak_bg_fill = rgb(hover);
            let focus = if dark {
                accent()
            } else {
                Color32::from_rgb(160, 67, 13)
            };
            v.widgets.active.bg_stroke.color = focus;
            v.selection.bg_fill = rgb(if dark { 0x2b2d2e } else { 0xe0e3e4 });
            v.selection.stroke.color = focus;
            v.window_corner_radius = 7.into();
            v.menu_corner_radius = 6.into();
            v.window_stroke = egui::Stroke::new(1.0_f32, rgb(line));
            v.window_shadow = egui::epaint::Shadow::NONE;
            v.popup_shadow = egui::epaint::Shadow::NONE;
            style.text_styles = [
                (egui::TextStyle::Small, egui::FontId::proportional(11.5)),
                (egui::TextStyle::Body, egui::FontId::proportional(13.5)),
                (egui::TextStyle::Button, egui::FontId::proportional(12.5)),
                (
                    egui::TextStyle::Heading,
                    egui::FontId::new(19.0, heading_family()),
                ),
                (egui::TextStyle::Monospace, egui::FontId::monospace(12.0)),
            ]
            .into();
            style.spacing.item_spacing = egui::vec2(8.0, 4.0);
            style.animation_time = 0.10;
            style.spacing.button_padding = egui::vec2(10.0, 5.0);
            style.spacing.interact_size.y = 29.0;
            style.spacing.scroll = egui::style::ScrollStyle::floating();
            style.spacing.scroll.bar_width = 8.0;
            style.spacing.scroll.floating_allocated_width = 0.0;
            style.spacing.scroll.handle_min_length = 24.0;
            style.spacing.scroll.active_background_opacity = 0.0;
            style.spacing.scroll.active_handle_opacity = 0.25;
            style.spacing.window_margin = 16.into();
            style.spacing.combo_width = 156.0;
        });
    }
}

pub(super) fn line_color(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgb(49, 51, 53)
    } else {
        Color32::from_rgb(210, 213, 214)
    }
}

pub(super) fn hairline(ui: &mut egui::Ui) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        egui::Stroke::new(1.0_f32, line_color(ui)),
    );
}

pub(super) fn section(ui: &mut egui::Ui, name: &str) {
    ui.add_space(12.0);
    ui.label(
        RichText::new(name)
            .font(egui::FontId::new(12.0, heading_family()))
            .weak(),
    );
    ui.add_space(3.0);
}

pub(super) fn settings_surface(ui: &mut egui::Ui, contents: impl FnOnce(&mut egui::Ui)) {
    // Settings groups use the content column itself, not another boxed surface.
    contents(ui);
}

pub(super) fn centered_column(ui: &mut egui::Ui, width: f32, contents: impl FnOnce(&mut egui::Ui)) {
    ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(width, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(width);
                contents(ui);
            },
        );
    });
}

pub(super) fn switch(
    ui: &mut egui::Ui,
    value: &mut bool,
    name: &str,
    id: egui::Id,
) -> egui::Response {
    let (_, rect) = ui.allocate_space(egui::vec2(44.0, 32.0));
    let mut response = ui
        .interact(rect, id.with("switch"), egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.clicked() {
        response.request_focus();
        *value = !*value;
        response.mark_changed();
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), *value, name)
    });
    let track = egui::Rect::from_center_size(
        egui::pos2(rect.right() - 17.0, rect.center().y),
        egui::vec2(34.0, 20.0),
    );
    let on_fill = if ui.visuals().dark_mode {
        Color32::from_rgb(210, 212, 213)
    } else {
        Color32::from_rgb(71, 77, 81)
    };
    let border = if response.has_focus() {
        ui_accent(ui)
    } else if *value {
        on_fill
    } else {
        Color32::from_rgb(114, 119, 122)
    };
    let fill = if *value {
        on_fill
    } else if response.hovered() {
        ui.visuals().widgets.hovered.bg_fill
    } else {
        ui.visuals().panel_fill
    };
    ui.painter().rect(
        track,
        10.0,
        fill,
        egui::Stroke::new(
            if response.has_focus() {
                2.0_f32
            } else {
                1.0_f32
            },
            border,
        ),
        egui::StrokeKind::Inside,
    );
    let t = ui.ctx().animate_bool(response.id, *value);
    let x = egui::lerp(track.left() + 10.0..=track.right() - 10.0, t);
    ui.painter().circle_filled(
        egui::pos2(x, track.center().y),
        6.0,
        if *value {
            if ui.visuals().dark_mode {
                Color32::from_rgb(29, 32, 33)
            } else {
                Color32::WHITE
            }
        } else {
            ui.visuals().weak_text_color()
        },
    );
    response
}

pub(super) fn ui_accent(ui: &egui::Ui) -> Color32 {
    ui.visuals().selection.stroke.color
}

pub(super) fn about_link(ui: &mut egui::Ui, title: &str, url: &str) {
    let width = ui.available_width();
    let galley = ui.painter().layout(
        title.to_owned(),
        egui::FontId::proportional(12.5),
        ui.visuals().text_color(),
        (width - 25.0).max(20.0),
    );
    let height = (galley.size().y + 12.0).max(32.0);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Link, ui.is_enabled(), title));
    if response.hovered() || response.has_focus() {
        ui.painter()
            .rect_filled(rect, 4.0, ui.visuals().faint_bg_color);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            4.0,
            egui::Stroke::new(1.5_f32, ui_accent(ui)),
            egui::StrokeKind::Inside,
        );
    }
    ui.painter().galley(
        rect.left_center() - egui::vec2(0.0, galley.size().y * 0.5),
        galley,
        ui.visuals().text_color(),
    );
    let c = rect.right_center() - egui::vec2(6.0, 0.0);
    let st = egui::Stroke::new(1.2_f32, ui.visuals().weak_text_color());
    ui.painter()
        .line_segment([c + egui::vec2(-3.5, 3.5), c + egui::vec2(3.5, -3.5)], st);
    ui.painter().add(egui::Shape::line(
        vec![
            c + egui::vec2(-1.5, -3.5),
            c + egui::vec2(3.5, -3.5),
            c + egui::vec2(3.5, 1.5),
        ],
        st,
    ));
    if response.clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    }
    hairline(ui);
}

pub(super) fn preference_help(ui: &mut egui::Ui, name: &str, detail: &str) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(25.0, 28.0), egui::Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            ui.is_enabled(),
            format!("About {name}"),
        )
    });
    if response.hovered() || response.has_focus() {
        ui.painter()
            .rect_filled(rect.shrink(3.0), 4.0, ui.visuals().widgets.hovered.bg_fill);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.shrink(2.0),
            4.0,
            egui::Stroke::new(1.0_f32, ui_accent(ui)),
            egui::StrokeKind::Inside,
        );
    }
    let c = rect.center();
    let color = ui.visuals().weak_text_color();
    ui.painter()
        .circle_stroke(c, 6.0, egui::Stroke::new(1.0_f32, color));
    ui.painter()
        .circle_filled(c + egui::vec2(0.0, -2.5), 0.8, color);
    ui.painter().line_segment(
        [c + egui::vec2(0.0, -0.5), c + egui::vec2(0.0, 3.0)],
        egui::Stroke::new(1.1_f32, color),
    );
    let popup_id = egui::Popup::default_response_id(&response);
    egui::Popup::menu(&response).show(|ui| {
        ui.set_max_width(280.0);
        ui.set_min_width(250.0);
        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.label(RichText::new(name).strong());
            ui.add_space(4.0);
            ui.add(egui::Label::new(RichText::new(detail).size(12.5)).wrap());
        });
    });
    if !response.interact_rect.contains(response.rect.center())
        && egui::Popup::is_id_open(ui.ctx(), popup_id)
    {
        egui::Popup::close_id(ui.ctx(), popup_id);
    }
}

pub(super) fn clear_search_button(ui: &mut egui::Ui) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(22.0, 26.0), egui::Sense::click());
    let response = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Clear search");
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), "Clear search")
    });
    if response.hovered() || response.has_focus() {
        ui.painter()
            .rect_filled(rect.shrink(2.0), 4.0, ui.visuals().widgets.hovered.bg_fill);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.shrink(2.0),
            4.0,
            egui::Stroke::new(1.0_f32, ui_accent(ui)),
            egui::StrokeKind::Inside,
        );
    }
    let c = rect.center();
    let stroke = egui::Stroke::new(1.4_f32, ui.visuals().weak_text_color());
    for (a, b) in [((-3.5, -3.5), (3.5, 3.5)), ((-3.5, 3.5), (3.5, -3.5))] {
        ui.painter()
            .line_segment([c + egui::vec2(a.0, a.1), c + egui::vec2(b.0, b.1)], stroke);
    }
    response
}

pub(super) fn search_icon(ui: &egui::Ui, c: egui::Pos2) {
    // The circle's visual mass sits above its diagonal handle.
    let c = c + egui::vec2(0.0, 0.5);
    let p = ui.painter();
    let stroke = egui::Stroke::new(1.4_f32, ui.visuals().weak_text_color());
    p.circle_stroke(c - egui::vec2(1.5, 1.5), 4.2, stroke);
    p.line_segment([c + egui::vec2(1.5, 1.5), c + egui::vec2(5.4, 5.4)], stroke);
}

pub(super) fn nav_icon(ui: &egui::Ui, page: Page, c: egui::Pos2, color: Color32) {
    let p = ui.painter();
    let st = egui::Stroke::new(1.35_f32, color);
    let q = |x: f32, y: f32| c + egui::vec2(x, y);
    let path = |coords: &[(f32, f32)]| {
        p.add(egui::Shape::line(
            coords.iter().map(|&(x, y)| q(x, y)).collect(),
            st,
        ));
    };
    match page {
        Page::Playback => path(&[(-4.0, -5.5), (5.0, 0.0), (-4.0, 5.5), (-4.0, -5.5)]),
        Page::Picture => {
            p.rect_stroke(
                egui::Rect::from_center_size(c, egui::vec2(12.0, 10.0)),
                1.0,
                st,
                egui::StrokeKind::Inside,
            );
            path(&[
                (-5.0, 3.0),
                (-1.5, -1.0),
                (1.0, 1.3),
                (3.0, -0.8),
                (5.0, 1.1),
            ]);
        }
        Page::Sound => {
            path(&[
                (-6.0, -2.5),
                (-3.0, -2.5),
                (0.0, -5.5),
                (0.0, 5.5),
                (-3.0, 2.5),
                (-6.0, 2.5),
                (-6.0, -2.5),
            ]);
            path(&[(2.0, -3.0), (3.5, 0.0), (2.0, 3.0)]);
            path(&[(4.0, -5.0), (6.0, 0.0), (4.0, 5.0)]);
        }
        Page::Subtitles => {
            p.rect_stroke(
                egui::Rect::from_center_size(c, egui::vec2(13.0, 10.0)),
                1.0,
                st,
                egui::StrokeKind::Inside,
            );
            path(&[(-4.0, 0.0), (4.0, 0.0)]);
            path(&[(-4.0, 2.8), (2.0, 2.8)]);
        }
        Page::Controls => {
            p.rect_stroke(
                egui::Rect::from_center_size(c, egui::vec2(13.0, 9.0)),
                1.0,
                st,
                egui::StrokeKind::Inside,
            );
            for x in [-3.8, 0.0, 3.8] {
                p.circle_filled(q(x, -1.7), 0.7, color);
            }
            path(&[(-3.5, 1.8), (3.5, 1.8)]);
        }
        Page::Streaming => {
            for (r, y) in [(6.0, -4.0), (4.0, -1.2), (2.0, 1.5)] {
                path(&[
                    (-r, y + 2.0),
                    (-r * 0.5, y),
                    (0.0, y - 0.4),
                    (r * 0.5, y),
                    (r, y + 2.0),
                ]);
            }
            p.circle_filled(q(0.0, 5.0), 0.9, color);
        }
        Page::Privacy => {
            path(&[
                (-5.0, -4.8),
                (0.0, -6.0),
                (5.0, -4.8),
                (5.0, 0.0),
                (3.0, 3.8),
                (0.0, 6.0),
                (-3.0, 3.8),
                (-5.0, 0.0),
                (-5.0, -4.8),
            ]);
            path(&[(-2.5, 0.0), (-0.5, 2.0), (2.8, -1.5)]);
        }
        Page::Appearance => {
            p.circle_stroke(c, 5.7, st);
            path(&[(0.0, -5.5), (0.0, 5.5)]);
            for y in [-3.6, 0.0, 3.6] {
                path(&[(0.0, y), (4.0, y)]);
            }
        }
        Page::Updates => {
            path(&[
                (-5.0, -1.0),
                (-3.0, -4.7),
                (1.0, -5.5),
                (4.8, -2.0),
                (4.8, -5.9),
            ]);
            path(&[
                (4.8, 1.0),
                (3.0, 4.7),
                (-1.0, 5.5),
                (-4.8, 2.0),
                (-4.8, 5.9),
            ]);
        }
        Page::Configuration => {
            path(&[(-3.0, -4.0), (-6.0, 0.0), (-3.0, 4.0)]);
            path(&[(3.0, -4.0), (6.0, 0.0), (3.0, 4.0)]);
            path(&[(1.7, -6.0), (-1.7, 6.0)]);
        }
        Page::About => {
            p.circle_stroke(c, 5.7, st);
            p.circle_filled(q(0.0, -2.5), 0.8, color);
            path(&[(0.0, -0.5), (0.0, 3.0)]);
        }
    }
}

pub(super) fn nav_row(ui: &mut egui::Ui, page: Page, active: bool) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 31.0), egui::Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            active,
            page.name(),
        )
    });
    if active || response.hovered() {
        ui.painter()
            .rect_filled(rect, 4.0, ui.visuals().selection.bg_fill);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            5.0,
            egui::Stroke::new(1.5_f32, ui_accent(ui)),
            egui::StrokeKind::Inside,
        );
    }
    let color = if active || response.hovered() {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    nav_icon(
        ui,
        page,
        egui::pos2(rect.left() + 16.0, rect.center().y),
        color,
    );
    ui.painter().text(
        egui::pos2(rect.left() + 32.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        page.name(),
        if active {
            egui::FontId::new(13.0, heading_family())
        } else {
            egui::FontId::proportional(13.0)
        },
        color,
    );
    response
}

pub(super) fn heading_family() -> egui::FontFamily {
    egui::FontFamily::Name("neon-heading".into())
}

pub(super) fn about_icon(ctx: &egui::Context) -> egui::TextureHandle {
    ctx.load_texture(
        "mpv-about-artwork",
        egui::ColorImage::from_rgba_unmultiplied(
            [256, 256],
            include_bytes!("../../assets/mpv-icon-256.rgba"),
        ),
        egui::TextureOptions::LINEAR,
    )
}

pub(super) fn settings_icon() -> egui::IconData {
    let rgba = include_bytes!("../../assets/mpv-icon-64.rgba").to_vec();
    egui::IconData {
        rgba,
        width: 64,
        height: 64,
    }
}

pub(super) fn path_family() -> egui::FontFamily {
    egui::FontFamily::Name("configuration-path".into())
}

fn path_fallback_requests(path: &str) -> Vec<(&'static str, &'static [&'static str])> {
    let has = |start, end| path.chars().any(|c| (start..=end).contains(&(c as u32)));
    let mut requests = Vec::new();
    if has(0x0980, 0x09ff) {
        requests.push((
            "path-bengali",
            &[
                "Noto Sans Bengali",
                "Nirmala UI",
                "Bangla Sangam MN",
                "Vrinda",
            ][..],
        ));
    }
    if has(0x0900, 0x097f) {
        requests.push((
            "path-devanagari",
            &[
                "Noto Sans Devanagari",
                "Nirmala UI",
                "Devanagari Sangam MN",
                "Mangal",
            ][..],
        ));
    }
    if has(0x3040, 0x30ff) || has(0x3400, 0x9fff) || has(0xf900, 0xfaff) || has(0x20000, 0x2fa1f) {
        requests.push((
            "path-cjk",
            &[
                "Noto Sans CJK JP",
                "Hiragino Sans",
                "Yu Gothic UI",
                "Yu Gothic",
                "Meiryo",
                "Noto Sans CJK SC",
                "Microsoft YaHei",
                "PingFang SC",
            ][..],
        ));
    }
    if has(0x1100, 0x11ff) || has(0xac00, 0xd7af) {
        requests.push((
            "path-hangul",
            &["Malgun Gothic", "Apple SD Gothic Neo", "Noto Sans CJK KR"][..],
        ));
    }
    requests
}

pub(super) fn add_path_fonts(fonts: &mut egui::FontDefinitions, path: &str) -> bool {
    let requests = path_fallback_requests(path);
    if requests.is_empty() {
        return false;
    }
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    let mut remaining = 32 * 1024 * 1024;
    let mut added = false;
    for (name, families) in requests {
        for family in families {
            let Some(id) = db.query(&fontdb::Query {
                families: &[fontdb::Family::Name(family)],
                ..Default::default()
            }) else {
                continue;
            };
            let Some(Some(data)) = db.with_face_data(id, |bytes, index| {
                if bytes.len() > remaining {
                    return None;
                }
                remaining -= bytes.len();
                let mut data = egui::FontData::from_owned(bytes.to_vec());
                data.index = index;
                Some(data)
            }) else {
                continue;
            };
            fonts.font_data.insert(name.into(), data.into());
            fonts
                .families
                .entry(path_family())
                .or_default()
                .push(name.into());
            added = true;
            break;
        }
    }
    added
}

pub(super) fn bundled_fonts(paths: &InstallPaths) -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    for (name, filename, family) in [
        ("Inter", "Inter-Regular.ttf", egui::FontFamily::Proportional),
        ("Inter Semibold", "Inter-SemiBold.ttf", heading_family()),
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
    let heading = fonts.families.entry(heading_family()).or_default();
    heading.extend(
        fallback
            .iter()
            .filter(|name| name.as_str() != "Inter Semibold")
            .cloned(),
    );
    fonts
        .families
        .insert(egui::FontFamily::Name("subtitle-preview".into()), fallback);
    let mono = fonts
        .families
        .get(&egui::FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();
    fonts.families.insert(path_family(), mono);
    fonts
}

pub(super) fn dialog_frame(ctx: &egui::Context) -> egui::Frame {
    egui::Frame::popup(&ctx.style())
        .inner_margin(18)
        .corner_radius(8)
}
