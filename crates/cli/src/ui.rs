use crossterm::{cursor, execute, terminal};
use std::io::{self, IsTerminal, Write};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[derive(Clone, Copy, Default, clap::ValueEnum)]
pub enum Color {
    #[default]
    Auto,
    Always,
    Never,
}

#[derive(Clone, Copy, Default)]
pub struct Options {
    pub color: Color,
    pub no_progress: bool,
    pub plain: bool,
    pub verbose: bool,
    pub machine: bool,
}

static OPTIONS: OnceLock<Options> = OnceLock::new();

pub fn configure(options: Options) {
    let _ = OPTIONS.set(options);
}

fn options() -> Options {
    OPTIONS.get().copied().unwrap_or_default()
}

pub fn verbose() -> bool {
    options().verbose
}

pub fn is_tty() -> bool {
    io::stdout().is_terminal() && io::stderr().is_terminal()
}

pub fn can_prompt() -> bool {
    is_tty()
        && io::stdin().is_terminal()
        && std::env::var_os("CI").is_none()
        && std::env::var_os("NEON_NONINTERACTIVE").is_none()
}

fn ansi_terminal() -> bool {
    if !is_tty() || std::env::var("TERM").as_deref() == Ok("dumb") {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetConsoleMode(handle: *mut std::ffi::c_void, mode: *mut u32) -> i32;
            fn SetConsoleMode(handle: *mut std::ffi::c_void, mode: u32) -> i32;
        }
        let handle = io::stderr().as_raw_handle();
        let mut mode = 0;
        // SAFETY: stderr supplies the open console handle, and mode is an initialized out-parameter.
        unsafe {
            GetConsoleMode(handle, &raw mut mode) != 0
                && (mode & 4 != 0 || SetConsoleMode(handle, mode | 4) != 0)
        }
    }
    #[cfg(not(windows))]
    std::env::var_os("TERM").is_some()
}

fn color_enabled() -> bool {
    if options().plain || options().machine {
        return false;
    }
    match options().color {
        Color::Always => true,
        Color::Never => false,
        Color::Auto => {
            ansi_terminal()
                && std::env::var_os("NO_COLOR").is_none()
                && (std::env::var("CLICOLOR").as_deref() != Ok("0")
                    || std::env::var("CLICOLOR_FORCE").is_ok_and(|v| v != "0" && !v.is_empty()))
        }
    }
}

pub fn interactive_text_prompt() -> bool {
    can_prompt() && !options().plain && ansi_terminal()
}

pub fn interactive_prompt() -> bool {
    interactive_text_prompt() && terminal::size().is_ok_and(|(cols, rows)| cols >= 30 && rows >= 10)
}

fn live_enabled() -> bool {
    !options().plain
        && !options().machine
        && !options().no_progress
        && std::env::var("NEON_REDUCED_MOTION").as_deref() != Ok("1")
        && ansi_terminal()
        && terminal_width().is_some_and(|cols| cols >= 24)
}

fn unicode_supported() -> bool {
    if cfg!(windows) {
        return std::env::var_os("WT_SESSION").is_some() || std::env::var_os("TERM").is_some();
    }
    ["LC_ALL", "LC_CTYPE", "LANG"].iter().any(|key| {
        std::env::var(key).is_ok_and(|value| {
            let value = value.to_ascii_lowercase();
            value.contains("utf-8") || value.contains("utf8")
        })
    })
}

pub fn glyph(unicode: &'static str, ascii: &'static str) -> &'static str {
    if unicode_supported() { unicode } else { ascii }
}

pub fn terminal_width() -> Option<usize> {
    terminal::size()
        .ok()
        .map(|(width, _)| usize::from(width))
        .filter(|width| *width > 0)
        .or_else(|| {
            std::env::var("COLUMNS")
                .ok()?
                .parse::<usize>()
                .ok()
                .filter(|w| *w > 0)
        })
        .map(|width| width.min(500))
}

pub(crate) fn sanitize_text(text: &str) -> String {
    text.chars()
        .map(|ch| match ch {
            '\n' => '\n',
            ch if ch.is_control() => '\u{fffd}',
            ch => ch,
        })
        .collect()
}

pub(crate) fn single_line(text: &str) -> String {
    text.chars()
        .map(|ch| match ch {
            '\n' => ' ',
            ch if neon_core::title::unsafe_display_char(ch) => '\u{fffd}',
            ch => ch,
        })
        .collect()
}

pub(crate) fn truncate_to_width(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if text.width() <= max_width {
        return text.to_owned();
    }
    let ellipsis = glyph("…", ".");
    let mut out = String::new();
    let mut width = 0;
    for ch in text.chars() {
        let next = width + ch.width().unwrap_or(0);
        if next > max_width.saturating_sub(ellipsis.width()) {
            break;
        }
        out.push(ch);
        width = next;
    }
    out.push_str(ellipsis);
    out
}

fn style(text: &str, code: &str) -> String {
    if color_enabled() {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_owned()
    }
}

fn write_to(w: &mut impl Write, text: &str) {
    let _ = w.write_all(text.as_bytes());
    let _ = w.flush();
}

fn stderr(text: &str) {
    write_to(&mut io::stderr().lock(), text);
}

#[derive(Default)]
struct Live {
    shown: bool,
    phase: String,
    previous: String,
    details: Vec<String>,
    last_draw: Option<Instant>,
    session: bool,
}

static LIVE: Mutex<Live> = Mutex::new(Live {
    shown: false,
    phase: String::new(),
    previous: String::new(),
    details: Vec::new(),
    last_draw: None,
    session: false,
});

fn remember(live: &mut Live, text: String) {
    if live.details.last() == Some(&text) {
        return;
    }
    if live.details.len() >= 8 {
        live.details.remove(0);
    }
    live.details.push(text);
}

fn clear_locked(live: &mut Live) {
    if live.shown {
        stderr("\r\x1b[2K");
        live.shown = false;
    }
    live.previous.clear();
    live.last_draw = None;
}

pub fn clear_live() {
    let mut live = LIVE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    clear_locked(&mut live);
}

pub fn print_text(text: &str) {
    clear_live();
    write_to(&mut io::stdout().lock(), text);
}

pub fn command_error(text: &str) -> std::process::ExitCode {
    if options().machine {
        println!(
            "{}",
            serde_json::json!({"status": "error", "error": sanitize_text(text)})
        );
    } else {
        error_line(text);
    }
    std::process::ExitCode::FAILURE
}

pub fn error_line(text: &str) {
    clear_live();
    stderr(&format!("{}\n", sanitize_text(text)));
}

pub fn header(title: &str) {
    clear_live();
    let mut live = LIVE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    live.session = true;
    live.details.clear();
    live.phase.clear();
    drop(live);
    stderr(&format!("\n{}\n", style(&single_line(title), "1")));
}

pub fn subtitle(detail: &str) {
    clear_live();
    stderr(&format!("{}\n", style(&sanitize_text(detail), "90")));
}

pub fn bootstrap_summaries() {
    if verbose() {
        for (key, phase) in [
            ("NEON_RELEASE_SUMMARY", "Release"),
            ("NEON_PATH_SUMMARY", "PATH"),
        ] {
            if let Ok(summary) = std::env::var(key)
                && !summary.trim().is_empty()
            {
                phase_info(phase, summary.trim());
            }
        }
    }
}

pub fn status_live(phase: &str, detail: &str) {
    let mut live = LIVE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let phase = single_line(phase);
    let detail = single_line(detail);
    let changed = live.phase != phase;
    if changed {
        clear_locked(&mut live);
        live.phase = phase.clone();
        live.details.clear();
    }
    remember(&mut live, detail.clone());
    if !live_enabled() {
        if changed && is_tty() && !options().no_progress && !options().machine {
            stderr(&format!("{phase}  {detail}\n"));
        }
        return;
    }
    let width = terminal_width().unwrap_or(80).saturating_sub(1);
    let text = truncate_to_width(&format!("  {phase}  {detail}"), width);
    if live.shown
        && (text == live.previous
            || (live
                .last_draw
                .is_some_and(|last| last.elapsed() < Duration::from_millis(100))
                && !changed))
    {
        return;
    }
    stderr(&format!("\r\x1b[2K{}", style(&text, "90")));
    live.previous = text;
    live.last_draw = Some(Instant::now());
    live.shown = true;
}

pub fn detail(text: &str) {
    let phase = LIVE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .phase
        .clone();
    if !phase.is_empty() {
        status_live(&phase, text);
    }
}

fn phase(phase: &str, summary: &str, kind: &str) {
    clear_live();
    let label = single_line(phase);
    let summary = sanitize_text(summary);
    match kind {
        "done" if is_tty() => stderr(&format!("{}  {label}  {summary}\n", style("+", "32"))),
        "warn" => stderr(&format!("{}  {label}  {summary}\n", style("!", "33"))),
        _ => stderr(&format!("{label}  {summary}\n")),
    }
    let mut live = LIVE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    live.phase.clear();
    live.details.clear();
}

/// A measured percentile against a real frame deadline, never a quality score.
pub fn frame_budget(measured_ms: f64, deadline_ms: f64) -> String {
    if !measured_ms.is_finite()
        || !deadline_ms.is_finite()
        || measured_ms < 0.0
        || deadline_ms <= 0.0
    {
        return "frame budget unknown".into();
    }
    let remaining = deadline_ms - measured_ms;
    let text = if remaining >= 0.0 {
        format!("{remaining:.1} ms remaining of {deadline_ms:.1} ms")
    } else {
        format!("{:.1} ms beyond {deadline_ms:.1} ms", -remaining)
    };
    if options().plain || !is_tty() || terminal_width().unwrap_or(0) < 70 {
        return text;
    }
    let slots = 12_usize;
    let position =
        ((measured_ms / deadline_ms).clamp(0.0, 1.0) * (slots - 1) as f64).round() as usize;
    let rail = format!(
        "{}{}{}",
        glyph("─", "-").repeat(position),
        glyph("│", "|"),
        glyph("─", "-").repeat(slots - 1 - position)
    );
    format!("{rail} {text}")
}

pub fn phase_done(phase_name: &str, summary: &str) {
    phase(phase_name, summary, "done");
}
pub fn phase_info(phase_name: &str, summary: &str) {
    phase(phase_name, summary, "info");
}
pub fn phase_warn(phase_name: &str, summary: &str) {
    phase(phase_name, summary, "warn");
}

pub fn outro(msg: &str) {
    clear_live();
    let mut live = LIVE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    live.session = false;
    live.phase.clear();
    live.details.clear();
    drop(live);
    stderr(&format!("\n{}\n", style(&sanitize_text(msg), "1")));
}

pub fn fail_session(error: &str, log_path: &Path) -> bool {
    let mut live = LIVE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    clear_locked(&mut live);
    if !live.session {
        return false;
    }
    live.session = false;
    let mut log = format!("step: {}\n", live.phase);
    for detail in &live.details {
        log.push_str(&format!("detail: {detail}\n"));
    }
    let error = sanitize_text(error);
    log.push_str(&format!("error: {error}\n"));
    let wrote = crate::atomic::write_atomic(log_path, log.as_bytes()).is_ok();
    live.phase.clear();
    live.details.clear();
    drop(live);
    stderr(&format!("\n{} {error}\n", style("Error:", "31;1")));
    if wrote {
        stderr(&format!(
            "Log: {}\n",
            sanitize_text(&log_path.display().to_string())
        ));
    }
    true
}

#[derive(Clone, Copy)]
pub enum Tone {
    Normal,
    Heading,
    Muted,
    Focus,
    Warning,
}

pub struct Line {
    text: String,
    tone: Tone,
}

impl Line {
    pub fn new(text: impl Into<String>, tone: Tone) -> Self {
        Self {
            text: text.into(),
            tone,
        }
    }
}

pub struct InlinePrompt {
    rows: usize,
}

impl InlinePrompt {
    pub fn open() -> io::Result<Self> {
        clear_live();
        terminal::enable_raw_mode()?;
        if let Err(error) = execute!(io::stderr(), cursor::Hide, terminal::DisableLineWrap) {
            let _ = terminal::disable_raw_mode();
            let _ = execute!(io::stderr(), terminal::EnableLineWrap, cursor::Show);
            return Err(error);
        }
        Ok(Self { rows: 0 })
    }

    pub fn size() -> (usize, usize) {
        let (cols, rows) = terminal::size().unwrap_or((80, 24));
        (usize::from(cols).max(1), usize::from(rows).max(1))
    }

    pub fn draw(&mut self, lines: &[Line]) -> io::Result<()> {
        use crossterm::queue;
        let (width, height) = Self::size();
        let max_rows = height.saturating_sub(2).max(1);
        let mut output = io::stderr().lock();
        if self.rows > 0 {
            queue!(
                output,
                cursor::MoveUp(u16::try_from(self.rows).unwrap_or(u16::MAX)),
                cursor::MoveToColumn(0)
            )?;
        }
        let count = lines.len().min(max_rows);
        let total = count.max(self.rows);
        for i in 0..total {
            queue!(
                output,
                cursor::MoveToColumn(0),
                terminal::Clear(terminal::ClearType::CurrentLine)
            )?;
            if let Some(line) = lines.get(i).filter(|_| i < count) {
                let text = truncate_to_width(&single_line(&line.text), width.saturating_sub(1));
                let styled = match line.tone {
                    Tone::Normal => text,
                    Tone::Heading => style(&text, "1"),
                    Tone::Muted => style(&text, "90"),
                    Tone::Focus => style(&text, "1;7"),
                    Tone::Warning => style(&text, "33"),
                };
                write!(output, "{styled}")?;
            }
            write!(output, "\r\n")?;
        }
        if total > count {
            queue!(
                output,
                cursor::MoveUp(u16::try_from(total - count).unwrap_or(u16::MAX))
            )?;
        }
        output.flush()?;
        self.rows = count;
        Ok(())
    }

    fn clear(&mut self) -> io::Result<()> {
        if self.rows == 0 {
            return Ok(());
        }
        let mut output = io::stderr().lock();
        execute!(
            output,
            cursor::MoveUp(u16::try_from(self.rows).unwrap_or(u16::MAX)),
            cursor::MoveToColumn(0),
            terminal::Clear(terminal::ClearType::FromCursorDown)
        )?;
        self.rows = 0;
        Ok(())
    }
}

impl Drop for InlinePrompt {
    fn drop(&mut self) {
        let _ = self.clear();
        let _ = execute!(io::stderr(), terminal::EnableLineWrap, cursor::Show);
        let _ = terminal::disable_raw_mode();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn width_and_control_sanitization() {
        assert_eq!(truncate_to_width("short", 10), "short");
        assert_eq!(truncate_to_width("abcdefghij", 0), "");
        assert_eq!(truncate_to_width("你好世界你好", 5).width(), 5);
        assert_eq!(single_line("a\x1b[31mb\tc\nd"), "a\u{fffd}[31mb\u{fffd}c d");
        assert_eq!(
            single_line("বাংলা\u{202e}日本語\u{2028}title"),
            "বাংলা\u{fffd}日本語\u{fffd}title"
        );
    }
    #[test]
    fn live_details_are_bounded() {
        let mut live = Live::default();
        for i in 0..20 {
            remember(&mut live, i.to_string());
        }
        assert_eq!(live.details.len(), 8);
        assert_eq!(live.details[0], "12");
        remember(&mut live, "19".to_owned());
        assert_eq!(live.details.len(), 8);
    }
}
