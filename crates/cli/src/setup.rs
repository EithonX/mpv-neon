use crate::ui::{self, InlinePrompt, Line, Tone};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use neon_core::config::{InputPreset, NeonConfig, SubtitleMode, TierSetting, UpdateChannel};
use std::io::{self, Write};
use std::path::Path;

#[derive(Clone, Copy)]
pub struct Locked {
    pub tier: bool,
    pub preset: bool,
}

#[derive(Clone)]
pub struct Profile {
    cfg: NeonConfig,
    keys: Vec<&'static str>,
}

impl Profile {
    pub fn apply(self, cfg: &mut NeonConfig) -> Vec<&'static str> {
        for key in &self.keys {
            match *key {
                "hardware.tier" => cfg.hardware.tier = self.cfg.hardware.tier,
                "input.preset" => cfg.input.preset = self.cfg.input.preset,
                "audio.alang" => cfg.audio.alang.clone_from(&self.cfg.audio.alang),
                "subtitles.slang" => cfg.subtitles.slang.clone_from(&self.cfg.subtitles.slang),
                "subtitles.default_mode" => {
                    cfg.subtitles.default_mode = self.cfg.subtitles.default_mode
                }
                "ui.hub_history" => cfg.ui.hub_history = self.cfg.ui.hub_history,
                "skip.aniskip" => cfg.skip.aniskip = self.cfg.skip.aniskip,
                _ => unreachable!(),
            }
        }
        self.keys
    }
    fn pin(&mut self, key: &'static str) {
        if !self.keys.contains(&key) {
            self.keys.push(key);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    Selected(usize),
    Back,
    Cancel,
}

fn plain_choice(
    title: &str,
    summary: &[String],
    labels: &[String],
    focus: usize,
) -> Result<Choice, String> {
    let mut output = io::stderr().lock();
    writeln!(output, "\n{title}").map_err(|e| e.to_string())?;
    for line in summary {
        writeln!(output, "{}", ui::sanitize_text(line)).map_err(|e| e.to_string())?;
    }
    for (i, label) in labels.iter().enumerate() {
        writeln!(
            output,
            "  {}. {}{}",
            i + 1,
            ui::sanitize_text(label),
            if focus == i { "  (current)" } else { "" }
        )
        .map_err(|e| e.to_string())?;
    }
    loop {
        write!(output, "Choose [{}], b back, q cancel: ", focus + 1)
            .and_then(|()| output.flush())
            .map_err(|e| e.to_string())?;
        let mut line = String::new();
        if io::stdin()
            .read_line(&mut line)
            .map_err(|e| e.to_string())?
            == 0
        {
            return Ok(Choice::Cancel);
        }
        match line.trim().to_ascii_lowercase().as_str() {
            "" => return Ok(Choice::Selected(focus)),
            "b" => return Ok(Choice::Back),
            "q" => return Ok(Choice::Cancel),
            v => {
                if let Ok(index) = v.parse::<usize>()
                    && (1..=labels.len()).contains(&index)
                {
                    return Ok(Choice::Selected(index - 1));
                }
                writeln!(output, "Choose a number from 1 to {}.", labels.len())
                    .map_err(|e| e.to_string())?;
            }
        }
    }
}

fn choose(
    title: &str,
    summary: &[String],
    labels: &[String],
    focus: usize,
) -> Result<Choice, String> {
    if !ui::interactive_prompt() {
        return plain_choice(title, summary, labels, focus);
    }
    let mut prompt = InlinePrompt::open().map_err(|e| format!("Cannot open setup: {e}"))?;
    let mut focus = focus.min(labels.len().saturating_sub(1));
    loop {
        let (width, height) = InlinePrompt::size();
        if height < 10
            || summary.len() + 9 > height
            || summary
                .iter()
                .any(|line| unicode_width::UnicodeWidthStr::width(line.as_str()) >= width)
        {
            drop(prompt);
            return plain_choice(title, summary, labels, focus);
        }
        let available = height.saturating_sub(8).max(1);
        let summary_count = summary.len().min(available.saturating_sub(1));
        let menu_size = available.saturating_sub(summary_count).max(1);
        let start = focus
            .saturating_sub(menu_size - 1)
            .min(labels.len().saturating_sub(menu_size));
        let mut lines = vec![Line::new(title, Tone::Heading), Line::new("", Tone::Normal)];
        for line in summary.iter().take(summary_count) {
            lines.push(Line::new(line, Tone::Muted));
        }
        if summary_count < summary.len() {
            lines.push(Line::new(
                "Customize to review all preferences.",
                Tone::Muted,
            ));
        }
        if summary_count > 0 {
            lines.push(Line::new("", Tone::Normal));
        }
        for (i, label) in labels.iter().enumerate().skip(start).take(menu_size) {
            let selected = i == focus;
            lines.push(Line::new(
                format!(
                    "{}  {label}",
                    if selected { ui::glyph("›", ">") } else { " " }
                ),
                if selected { Tone::Focus } else { Tone::Normal },
            ));
        }
        lines.push(Line::new("", Tone::Normal));
        lines.push(Line::new(
            format!(
                "{} move   Enter select   Esc back",
                ui::glyph("↑↓", "Up/Down")
            ),
            Tone::Muted,
        ));
        prompt.draw(&lines).map_err(|e| e.to_string())?;
        if let Event::Key(key) = event::read().map_err(|e| e.to_string())?
            && key.kind != KeyEventKind::Release
        {
            if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
                return Ok(Choice::Cancel);
            }
            match key.code {
                KeyCode::Up => focus = (focus + labels.len() - 1) % labels.len(),
                KeyCode::Down => focus = (focus + 1) % labels.len(),
                KeyCode::Enter if key.kind == KeyEventKind::Press => {
                    return Ok(Choice::Selected(focus));
                }
                KeyCode::Esc if key.kind == KeyEventKind::Press => return Ok(Choice::Back),
                _ => {}
            }
        }
    }
}

pub const LANGUAGES: &[(&str, &str)] = &[
    ("en", "English"),
    ("ja", "Japanese"),
    ("bn", "Bengali"),
    ("hi", "Hindi"),
    ("es", "Spanish"),
    ("fr", "French"),
    ("ko", "Korean"),
    ("zh", "Chinese"),
    ("de", "German"),
    ("ar", "Arabic"),
    ("ru", "Russian"),
    ("pt", "Portuguese"),
    ("it", "Italian"),
    ("ta", "Tamil"),
    ("te", "Telugu"),
    ("ur", "Urdu"),
    ("vi", "Vietnamese"),
    ("th", "Thai"),
    ("id", "Indonesian"),
    ("tr", "Turkish"),
    ("pl", "Polish"),
    ("uk", "Ukrainian"),
    ("nl", "Dutch"),
    ("sv", "Swedish"),
    ("bg", "Bulgarian"),
    ("ca", "Catalan"),
    ("cs", "Czech"),
    ("da", "Danish"),
    ("el", "Greek"),
    ("et", "Estonian"),
    ("eu", "Basque"),
    ("fa", "Persian"),
    ("fi", "Finnish"),
    ("gl", "Galician"),
    ("gu", "Gujarati"),
    ("he", "Hebrew"),
    ("hr", "Croatian"),
    ("hu", "Hungarian"),
    ("kn", "Kannada"),
    ("lt", "Lithuanian"),
    ("lv", "Latvian"),
    ("ml", "Malayalam"),
    ("mr", "Marathi"),
    ("ms", "Malay"),
    ("nb", "Norwegian Bokmål"),
    ("ne", "Nepali"),
    ("nn", "Norwegian Nynorsk"),
    ("no", "Norwegian"),
    ("pa", "Punjabi"),
    ("ro", "Romanian"),
    ("si", "Sinhala"),
    ("sk", "Slovak"),
    ("sl", "Slovenian"),
    ("sr", "Serbian"),
];

pub fn language_name(code: &str) -> &str {
    let tag = neon_core::subs::scorer::LangTag::parse(code);
    let base = tag
        .as_ref()
        .filter(|tag| tag.script.is_none() && tag.region.is_none())
        .map_or(code, |tag| tag.base.as_str());
    LANGUAGES
        .iter()
        .find(|(key, _)| *key == base)
        .map_or(code, |(_, name)| *name)
}

pub fn language_summary(codes: &[String]) -> String {
    if codes.is_empty() {
        return "mpv automatic".into();
    }
    codes
        .iter()
        .map(|code| language_name(code))
        .collect::<Vec<_>>()
        .join(" → ")
}

pub fn valid_code(code: &str) -> bool {
    (2..=3).contains(&code.len()) && code.bytes().all(|ch| ch.is_ascii_lowercase())
}

fn filter_languages(query: &str, current: &[String]) -> Vec<String> {
    let lower = query.to_ascii_lowercase();
    let mut list = LANGUAGES
        .iter()
        .filter(|(code, name)| code.contains(&lower) || name.to_ascii_lowercase().contains(&lower))
        .map(|(code, _)| (*code).to_owned())
        .collect::<Vec<_>>();
    for code in current.iter().chain(std::iter::once(&lower)) {
        if valid_code(code) && code.contains(&lower) && !list.contains(code) {
            list.push(code.clone());
        }
    }
    list
}

enum LanguageChoice {
    Saved(Vec<String>),
    Back,
    Cancel,
}

fn plain_languages(title: &str, current: &[String]) -> Result<LanguageChoice, String> {
    let mut output = io::stderr().lock();
    writeln!(output, "\n{title}: {}", language_summary(current)).map_err(|e| e.to_string())?;
    loop {
        write!(
            output,
            "Ordered language codes (en, ja), Enter keep, - automatic, b back, q cancel: "
        )
        .and_then(|()| output.flush())
        .map_err(|e| e.to_string())?;
        let mut raw = String::new();
        if io::stdin().read_line(&mut raw).map_err(|e| e.to_string())? == 0 {
            return Ok(LanguageChoice::Cancel);
        }
        let raw = raw.trim().to_ascii_lowercase();
        match raw.as_str() {
            "" => return Ok(LanguageChoice::Saved(current.to_vec())),
            "-" => return Ok(LanguageChoice::Saved(Vec::new())),
            "b" => return Ok(LanguageChoice::Back),
            "q" => return Ok(LanguageChoice::Cancel),
            _ => {}
        }
        let codes: Vec<_> = raw.split(',').map(|part| part.trim().to_owned()).collect();
        if codes.len() <= 6
            && codes.iter().all(|code| valid_code(code))
            && codes
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                == codes.len()
        {
            return Ok(LanguageChoice::Saved(codes));
        }
        writeln!(
            output,
            "Use up to six unique two- or three-letter language codes."
        )
        .map_err(|e| e.to_string())?;
    }
}

fn edit_languages(title: &str, current: &[String]) -> Result<LanguageChoice, String> {
    if !ui::interactive_prompt() {
        return plain_languages(title, current);
    }
    let mut prompt = InlinePrompt::open().map_err(|e| e.to_string())?;
    let mut draft = current.to_vec();
    let mut query = String::new();
    let mut focus = 0;
    loop {
        let (_, height) = InlinePrompt::size();
        if height < 10 {
            drop(prompt);
            return plain_languages(title, &draft);
        }
        let list = filter_languages(&query, &draft);
        focus = focus.min(list.len().saturating_sub(1));
        let visible = height.saturating_sub(9).max(1);
        let start = focus
            .saturating_sub(visible - 1)
            .min(list.len().saturating_sub(visible));
        let mut lines = vec![
            Line::new(title, Tone::Heading),
            Line::new(format!("Order: {}", language_summary(&draft)), Tone::Normal),
            Line::new(format!("Filter: {query}"), Tone::Muted),
            Line::new("", Tone::Normal),
        ];
        for (i, code) in list.iter().enumerate().skip(start).take(visible) {
            let selected = i == focus;
            let rank = draft
                .iter()
                .position(|v| v == code)
                .map_or(" ".into(), |i| (i + 1).to_string());
            lines.push(Line::new(
                format!(
                    "{}  [{rank}] {} ({code})",
                    if selected { ui::glyph("›", ">") } else { " " },
                    language_name(code)
                ),
                if selected { Tone::Focus } else { Tone::Normal },
            ));
        }
        if list.is_empty() {
            lines.push(Line::new("No matching languages", Tone::Muted));
        }
        lines.push(Line::new("", Tone::Normal));
        lines.push(Line::new(
            "Type to filter · Space toggle · Alt+Up/Down reorder",
            Tone::Muted,
        ));
        lines.push(Line::new(
            "Enter save   Esc discard   Ctrl+C cancel setup",
            Tone::Muted,
        ));
        prompt.draw(&lines).map_err(|e| e.to_string())?;
        if let Event::Key(key) = event::read().map_err(|e| e.to_string())?
            && key.kind != KeyEventKind::Release
        {
            if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
                return Ok(LanguageChoice::Cancel);
            }
            match key.code {
                KeyCode::Esc if key.kind == KeyEventKind::Press => return Ok(LanguageChoice::Back),
                KeyCode::Enter if key.kind == KeyEventKind::Press => {
                    return Ok(LanguageChoice::Saved(draft));
                }
                KeyCode::Backspace => {
                    query.pop();
                    focus = 0;
                }
                KeyCode::Up | KeyCode::Down if key.modifiers.contains(KeyModifiers::ALT) => {
                    if let Some(index) = list
                        .get(focus)
                        .and_then(|code| draft.iter().position(|v| v == code))
                    {
                        let dest = if key.code == KeyCode::Up {
                            index.checked_sub(1)
                        } else {
                            index.checked_add(1).filter(|i| *i < draft.len())
                        };
                        if let Some(dest) = dest {
                            draft.swap(index, dest);
                        }
                    }
                }
                KeyCode::Up if !list.is_empty() => focus = (focus + list.len() - 1) % list.len(),
                KeyCode::Down if !list.is_empty() => focus = (focus + 1) % list.len(),
                KeyCode::Char(' ') if key.kind == KeyEventKind::Press => {
                    if let Some(code) = list.get(focus) {
                        if let Some(index) = draft.iter().position(|v| v == code) {
                            draft.remove(index);
                        } else if draft.len() < 6 {
                            draft.push(code.clone());
                        }
                    }
                }
                KeyCode::Char(ch)
                    if ch.is_ascii_alphabetic()
                        && !key
                            .modifiers
                            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                        && query.len() < 64 =>
                {
                    query.push(ch.to_ascii_lowercase());
                    focus = 0;
                }
                _ => {}
            }
        }
    }
}

fn quality_name(tier: TierSetting) -> &'static str {
    match tier {
        TierSetting::Auto => "Automatic",
        TierSetting::Lite => "Lite",
        TierSetting::Balanced => "Balanced",
        TierSetting::High => "High",
    }
}
fn preset_name(preset: InputPreset) -> &'static str {
    match preset {
        InputPreset::Default => "Standard",
        InputPreset::Potplayer => "PotPlayer",
    }
}
fn sub_name(mode: SubtitleMode) -> &'static str {
    match mode {
        SubtitleMode::Primary => "Primary (smart)",
        SubtitleMode::Dual => "Dual (smart)",
        SubtitleMode::Off => "Off",
    }
}
fn on_off(v: bool) -> &'static str {
    if v { "On" } else { "Off" }
}
fn chapters(v: bool) -> &'static str {
    if v { "Online lookup" } else { "Local only" }
}

pub fn run(cfg: NeonConfig, location: &Path, locked: Locked) -> Result<Option<Profile>, String> {
    let mut profile = Profile {
        cfg,
        keys: Vec::new(),
    };
    let mut review_focus = 0;
    loop {
        let cfg = &profile.cfg;
        let channel = match cfg.updates.channel {
            UpdateChannel::Stable => "Stable",
            UpdateChannel::Beta => "Beta",
        };
        let summary = vec![
            format!("Release channel  {channel}"),
            format!("Location    {}", location.display()),
            format!("Quality     {}", quality_name(cfg.hardware.tier)),
            format!("Controls    {}", preset_name(cfg.input.preset)),
            format!("Audio        {}", language_summary(&cfg.audio.alang)),
            format!(
                "Subtitles    {} · {}",
                language_summary(&cfg.subtitles.slang),
                sub_name(cfg.subtitles.default_mode)
            ),
            format!(
                "History      {}",
                if cfg.ui.hub_history { "Local" } else { "Off" }
            ),
            format!("Chapters     {}", chapters(cfg.skip.aniskip)),
        ];
        match choose(
            "Set up Neon",
            &summary,
            &["Install Neon".into(), "Customize".into(), "Cancel".into()],
            review_focus,
        )? {
            Choice::Selected(0) => return Ok(Some(profile)),
            Choice::Selected(1) => {
                if !customize(&mut profile, locked)? {
                    return Ok(None);
                }
                review_focus = 0;
            }
            Choice::Selected(_) | Choice::Back | Choice::Cancel => return Ok(None),
        }
    }
}

fn customize(profile: &mut Profile, locked: Locked) -> Result<bool, String> {
    let mut focus = 0;
    loop {
        let cfg = &profile.cfg;
        let mut labels = Vec::new();
        let mut fields = Vec::new();
        if !locked.tier {
            labels.push(format!(
                "Quality         {}",
                quality_name(cfg.hardware.tier)
            ));
            fields.push(0);
        }
        if !locked.preset {
            labels.push(format!("Controls        {}", preset_name(cfg.input.preset)));
            fields.push(1);
        }
        labels.extend([
            format!("Audio languages     {}", language_summary(&cfg.audio.alang)),
            format!(
                "Subtitle languages  {}",
                language_summary(&cfg.subtitles.slang)
            ),
            format!(
                "Subtitle mode       {}",
                sub_name(cfg.subtitles.default_mode)
            ),
            format!("Local history       {}", on_off(cfg.ui.hub_history)),
            format!("Chapter lookup      {}", chapters(cfg.skip.aniskip)),
            "Review and install".into(),
        ]);
        fields.extend([2, 3, 4, 5, 6, 7]);
        let idx = match choose("Customize setup", &[], &labels, focus)? {
            Choice::Back => return Ok(true),
            Choice::Cancel => return Ok(false),
            Choice::Selected(idx) => idx,
        };
        focus = idx;
        match fields[idx] {
            0 => {
                let options = [
                    TierSetting::Auto,
                    TierSetting::Lite,
                    TierSetting::Balanced,
                    TierSetting::High,
                ];
                let labels = options
                    .iter()
                    .map(|tier| quality_name(*tier).to_owned())
                    .collect::<Vec<_>>();
                match choose(
                    "Quality profile",
                    &["Automatic adapts to available hardware.".into()],
                    &labels,
                    options
                        .iter()
                        .position(|v| *v == cfg.hardware.tier)
                        .unwrap_or(0),
                )? {
                    Choice::Selected(i) => {
                        profile.cfg.hardware.tier = options[i];
                        profile.pin("hardware.tier");
                    }
                    Choice::Cancel => return Ok(false),
                    Choice::Back => {}
                }
            }
            1 => match choose(
                "Controls",
                &[],
                &["Standard".into(), "PotPlayer".into()],
                usize::from(cfg.input.preset == InputPreset::Potplayer),
            )? {
                Choice::Selected(i) => {
                    profile.cfg.input.preset = if i == 0 {
                        InputPreset::Default
                    } else {
                        InputPreset::Potplayer
                    };
                    profile.pin("input.preset");
                }
                Choice::Cancel => return Ok(false),
                Choice::Back => {}
            },
            2 | 3 => {
                let audio = fields[idx] == 2;
                let (title, current) = if audio {
                    ("Preferred audio", &cfg.audio.alang)
                } else {
                    ("Preferred subtitles", &cfg.subtitles.slang)
                };
                match edit_languages(title, current)? {
                    LanguageChoice::Saved(codes) => {
                        if audio {
                            profile.cfg.audio.alang = codes;
                            profile.pin("audio.alang");
                        } else {
                            profile.cfg.subtitles.slang = codes;
                            profile.pin("subtitles.slang");
                        }
                    }
                    LanguageChoice::Back => {}
                    LanguageChoice::Cancel => return Ok(false),
                }
            }
            4 => {
                let options = [SubtitleMode::Primary, SubtitleMode::Dual, SubtitleMode::Off];
                let labels = options
                    .iter()
                    .map(|mode| sub_name(*mode).to_owned())
                    .collect::<Vec<_>>();
                match choose(
                    "Subtitle mode",
                    &[
                        "Primary selects full dialogue when available.".into(),
                        "Dual pairs complementary tracks when available.".into(),
                    ],
                    &labels,
                    options
                        .iter()
                        .position(|v| *v == cfg.subtitles.default_mode)
                        .unwrap_or(0),
                )? {
                    Choice::Selected(i) => {
                        profile.cfg.subtitles.default_mode = options[i];
                        profile.pin("subtitles.default_mode");
                    }
                    Choice::Cancel => return Ok(false),
                    Choice::Back => {}
                }
            }
            5 => match choose(
                "Local history",
                &["Remember local resume positions on this device.".into()],
                &["On".into(), "Off".into()],
                usize::from(!cfg.ui.hub_history),
            )? {
                Choice::Selected(i) => {
                    profile.cfg.ui.hub_history = i == 0;
                    profile.pin("ui.hub_history");
                }
                Choice::Cancel => return Ok(false),
                Choice::Back => {}
            },
            6 => match choose(
                "Chapter lookup",
                &[
                    "Online skip lookups send a confirmed title to AniList, a MyAnimeList ID, episode and duration to AniSkip, or IMDb ID, optional season/episode and duration to SkipDB."
                        .into(),
                ],
                &["Local chapters only".into(), "Online lookup".into()],
                usize::from(cfg.skip.aniskip),
            )? {
                Choice::Selected(i) => {
                    profile.cfg.skip.aniskip = i == 1;
                    profile.pin("skip.aniskip");
                }
                Choice::Cancel => return Ok(false),
                Choice::Back => {}
            },
            _ => return Ok(true),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_pins_only_intent_and_retains_machine_calibration() {
        let mut profile = Profile {
            cfg: NeonConfig::default(),
            keys: Vec::new(),
        };
        assert!(!profile.cfg.skip.aniskip);
        profile.cfg.subtitles.slang = vec!["bn".to_owned(), "en".to_owned()];
        profile.pin("subtitles.slang");
        profile.pin("subtitles.slang");
        let mut cfg = NeonConfig::default();
        cfg.hardware.calibrated_tier = neon_core::config::HardwareTier::High;
        let keys = profile.apply(&mut cfg);
        assert_eq!(keys, ["subtitles.slang"]);
        assert_eq!(cfg.subtitles.slang, ["bn", "en"]);
        assert_eq!(
            cfg.hardware.calibrated_tier,
            neon_core::config::HardwareTier::High
        );
        assert!(!cfg.skip.aniskip);
    }
    #[test]
    fn language_search_retains_custom_codes_and_validates_codes() {
        assert_eq!(filter_languages("japa", &[]), ["ja"]);
        assert!(filter_languages("tam", &[]).contains(&"ta".into()));
        assert!(filter_languages("fil", &[]).contains(&"fil".into()));
        assert!(!valid_code("../"));
        assert_eq!(language_name("JPN"), "Japanese");
        assert_eq!(language_name("fas"), "Persian");
        assert_eq!(language_name("pt-BR"), "pt-BR");
        assert_eq!(language_name("qaa"), "qaa");
        assert_eq!(
            language_summary(&["ja".into(), "en".into()]),
            "Japanese → English"
        );
    }
}
