use std::io::{self, IsTerminal, Write};
use std::sync::Mutex;
use std::time::Instant;

pub fn is_tty() -> bool {
    io::stdout().is_terminal()
}

fn parse_columns(raw: Option<&str>) -> Option<usize> {
    raw.and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|width| *width >= 20)
        .map(|width| width.min(500))
}

#[cfg(unix)]
fn ioctl_terminal_width() -> Option<usize> {
    #[repr(C)]
    struct Winsize {
        ws_row: u16,
        ws_col: u16,
        ws_xpixel: u16,
        ws_ypixel: u16,
    }
    unsafe extern "C" {
        fn ioctl(fd: i32, request: u64, ...) -> i32;
    }
    #[cfg(target_os = "macos")]
    const TIOCGWINSZ: u64 = 0x4008_7468;
    #[cfg(not(target_os = "macos"))]
    const TIOCGWINSZ: u64 = 0x5413;
    for fd in [1, 2] {
        let mut size = Winsize {
            ws_row: 0,
            ws_col: 0,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: TIOCGWINSZ takes a pointer to the initialized repr(C) Winsize passed here.
        let result = unsafe { ioctl(fd, TIOCGWINSZ, &raw mut size) };
        if result == 0 && size.ws_col >= 20 {
            return Some((size.ws_col as usize).min(500));
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn console_terminal_width() -> Option<usize> {
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Coord {
        x: i16,
        y: i16,
    }
    #[repr(C)]
    struct ConsoleScreenBufferInfo {
        size: Coord,
        cursor_position: Coord,
        attributes: u16,
        window: [i16; 4],
        maximum_window_size: Coord,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(std_handle: i32) -> *mut std::ffi::c_void;
        fn GetConsoleScreenBufferInfo(
            handle: *mut std::ffi::c_void,
            info: *mut ConsoleScreenBufferInfo,
        ) -> i32;
    }
    // SAFETY: GetStdHandle takes only the constant STD_OUTPUT_HANDLE selector.
    let handle = unsafe { GetStdHandle(-11) };
    if handle.is_null() || handle as isize == -1 {
        return None;
    }
    let mut info = ConsoleScreenBufferInfo {
        size: Coord { x: 0, y: 0 },
        cursor_position: Coord { x: 0, y: 0 },
        attributes: 0,
        window: [0; 4],
        maximum_window_size: Coord { x: 0, y: 0 },
    };
    // SAFETY: handle was checked valid above; info is a fully initialized repr(C) out-param.
    if unsafe { GetConsoleScreenBufferInfo(handle, &mut info) } == 0 {
        return None;
    }
    let width = i32::from(info.window[2]) - i32::from(info.window[0]) + 1;
    if width >= 20 {
        Some((width as usize).min(500))
    } else {
        None
    }
}

pub fn terminal_width() -> Option<usize> {
    if let Some(width) = parse_columns(std::env::var("COLUMNS").ok().as_deref()) {
        return Some(width);
    }
    #[cfg(unix)]
    {
        ioctl_terminal_width()
    }
    #[cfg(target_os = "windows")]
    {
        console_terminal_width()
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        None
    }
}

fn char_width(ch: char) -> usize {
    let code = ch as u32;
    if code < 0x20 || (0x7f..0xa0).contains(&code) {
        return 0;
    }
    if (0x300..0x370).contains(&code) || (0x1ab0..0x1b00).contains(&code) {
        return 0;
    }
    if (0x1100..0x1160).contains(&code)
        || (0x2e80..0xa4cf).contains(&code)
        || (0xac00..0xd7a4).contains(&code)
        || (0xf900..0xfaff).contains(&code)
        || (0xfe30..0xfe6f).contains(&code)
        || (0xff00..0xff60).contains(&code)
        || (0x1f300..0x1f650).contains(&code)
        || (0x20000..0x3fffd).contains(&code)
    {
        return 2;
    }
    1
}

fn display_width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

fn truncate_to_width(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if display_width(text) <= max_width {
        return text.to_string();
    }
    if max_width == 1 {
        return "…".to_string();
    }
    let mut out = String::new();
    let mut width = 0;
    for ch in text.chars() {
        let next = width + char_width(ch);
        if next > max_width - 1 {
            break;
        }
        out.push(ch);
        width = next;
    }
    out.push('…');
    out
}

fn fit(text: &str, prefix_width: usize) -> String {
    if !is_tty() {
        return text.to_string();
    }
    match terminal_width() {
        Some(width) => truncate_to_width(text, width.saturating_sub(prefix_width)),
        None => text.to_string(),
    }
}

fn write_best_effort_to<W: Write>(writer: &mut W, text: &str) {
    let _ = writer.write_all(text.as_bytes());
    let _ = writer.flush();
}

pub fn print_text(text: &str) {
    write_best_effort_to(&mut io::stdout().lock(), text);
}

pub fn error_line(text: &str) {
    write_best_effort_to(&mut io::stderr().lock(), &format!("{text}\n"));
}

fn emit_line(line: &str) {
    print_text(&format!("{line}\n"));
}

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

fn interactive_terminal_mode(
    windows: bool,
    stderr_tty: bool,
    no_color: bool,
    term: Option<&str>,
    vt_enabled: bool,
) -> bool {
    if !stderr_tty || no_color {
        return false;
    }
    if windows {
        return vt_enabled;
    }
    term.is_some_and(|term| term != "dumb")
}

fn interactive_terminal() -> bool {
    static ONCE: OnceLock<bool> = OnceLock::new();
    *ONCE.get_or_init(|| {
        #[cfg(target_os = "windows")]
        let vt_enabled = enable_virtual_terminal();
        #[cfg(not(target_os = "windows"))]
        let vt_enabled = true;
        interactive_terminal_mode(
            cfg!(windows),
            io::stderr().is_terminal(),
            std::env::var_os("NO_COLOR").is_some(),
            std::env::var("TERM").ok().as_deref(),
            vt_enabled,
        )
    })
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

fn glyph(unicode_glyph: &'static str, ascii: &'static str) -> &'static str {
    if unicode_supported() {
        unicode_glyph
    } else {
        ascii
    }
}

fn rail_glyph() -> &'static str {
    glyph("│", "|")
}

fn prompt_glyph(
    unicode_glyphs: bool,
    unicode_glyph: &'static str,
    fallback: &'static str,
) -> &'static str {
    if unicode_glyphs {
        unicode_glyph
    } else {
        fallback
    }
}

fn ansi_style(colors: bool, code: &str, text: &str) -> String {
    if colors {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_string()
    }
}

fn frame_rail(colors: bool, unicode_glyphs: bool) -> String {
    ansi_style(colors, "38;5;8", prompt_glyph(unicode_glyphs, "│", "|"))
}

fn intro_text(title: &str, colors: bool, unicode_glyphs: bool) -> String {
    format!(
        "{}  {title}\n{}\n",
        ansi_style(colors, "38;5;8", prompt_glyph(unicode_glyphs, "┌", "T")),
        frame_rail(colors, unicode_glyphs)
    )
}

fn outro_text(message: &str, colors: bool, unicode_glyphs: bool) -> String {
    format!(
        "{}  {message}\n",
        ansi_style(
            colors,
            "38;5;8",
            prompt_glyph(unicode_glyphs, "└", "\u{2014}")
        )
    )
}

fn outro_cancel_text(message: &str, colors: bool, unicode_glyphs: bool) -> String {
    format!(
        "{}  {}\n",
        ansi_style(
            colors,
            "38;5;8",
            prompt_glyph(unicode_glyphs, "└", "\u{2014}")
        ),
        ansi_style(colors, "31", message)
    )
}

fn log_text(symbol: &str, text: &str, colors: bool, unicode_glyphs: bool) -> String {
    let mut parts = Vec::new();
    let mut lines = text.lines().chain("\n".lines());
    if let Some(first) = lines.next() {
        parts.push(format!("{symbol}  {first}"));
    }
    for line in lines {
        parts.push(format!("{}  {line}", frame_rail(colors, unicode_glyphs)));
    }
    parts.push(String::new());
    parts.join("\n")
}

fn step_symbol(colors: bool, unicode_glyphs: bool) -> String {
    ansi_style(colors, "32", prompt_glyph(unicode_glyphs, "◇", "o"))
}

fn info_symbol(colors: bool, unicode_glyphs: bool) -> String {
    ansi_style(colors, "38;5;208", prompt_glyph(unicode_glyphs, "●", "*"))
}

fn warning_symbol(colors: bool, unicode_glyphs: bool) -> String {
    ansi_style(colors, "38;5;208", prompt_glyph(unicode_glyphs, "▲", "!"))
}

fn error_symbol(colors: bool, unicode_glyphs: bool) -> String {
    ansi_style(colors, "31", prompt_glyph(unicode_glyphs, "■", "x"))
}

#[cfg(target_os = "windows")]
fn enable_virtual_terminal() -> bool {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(std_handle: i32) -> *mut std::ffi::c_void;
        fn GetConsoleMode(handle: *mut std::ffi::c_void, mode: *mut u32) -> i32;
        fn SetConsoleMode(handle: *mut std::ffi::c_void, mode: u32) -> i32;
    }
    // SAFETY: GetStdHandle takes only the constant STD_OUTPUT_HANDLE selector.
    let handle = unsafe { GetStdHandle(-11) };
    if handle.is_null() || handle as isize == -1 {
        return false;
    }
    let mut mode = 0u32;
    // SAFETY: handle was checked valid above; mode is an initialized out-param.
    if unsafe { GetConsoleMode(handle, &mut mode) } == 0 {
        return false;
    }
    if mode & 0x0004 != 0 {
        return true;
    }
    // SAFETY: handle was checked valid above and mode came from GetConsoleMode.
    unsafe { SetConsoleMode(handle, mode | 0x0004) != 0 }
}

fn terminal_supports_color() -> bool {
    #[cfg(target_os = "windows")]
    {
        enable_virtual_terminal()
    }
    #[cfg(not(target_os = "windows"))]
    {
        interactive_terminal()
    }
}

fn color_output_enabled() -> bool {
    static ONCE: OnceLock<bool> = OnceLock::new();
    *ONCE.get_or_init(|| {
        let supported = terminal_supports_color();
        (supported && std::env::var("CLICOLOR").unwrap_or_else(|_| "1".into()) != "0")
            || std::env::var("CLICOLOR_FORCE").unwrap_or_else(|_| "0".into()) != "0"
    })
}

fn unicode_glyphs_supported() -> bool {
    static ONCE: OnceLock<bool> = OnceLock::new();
    *ONCE.get_or_init(|| {
        #[cfg(target_os = "macos")]
        {
            true
        }
        #[cfg(target_os = "windows")]
        {
            std::env::var("WT_SESSION").is_ok()
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            std::env::var("LANG").is_ok_and(|lang| lang.to_uppercase().ends_with("UTF-8"))
        }
    })
}

fn prompt_intro(title: &str) {
    write_best_effort_to(
        &mut io::stderr().lock(),
        &intro_text(title, color_output_enabled(), unicode_glyphs_supported()),
    );
}

fn prompt_outro(message: &str) {
    write_best_effort_to(
        &mut io::stderr().lock(),
        &outro_text(message, color_output_enabled(), unicode_glyphs_supported()),
    );
}

fn prompt_outro_cancel(message: &str) {
    write_best_effort_to(
        &mut io::stderr().lock(),
        &outro_cancel_text(message, color_output_enabled(), unicode_glyphs_supported()),
    );
}

fn log_with(symbol: &str, text: &str) {
    write_best_effort_to(
        &mut io::stderr().lock(),
        &log_text(
            symbol,
            text,
            color_output_enabled(),
            unicode_glyphs_supported(),
        ),
    );
}

fn log_step(text: &str) {
    log_with(
        &step_symbol(color_output_enabled(), unicode_glyphs_supported()),
        text,
    );
}

fn log_info(text: &str) {
    log_with(
        &info_symbol(color_output_enabled(), unicode_glyphs_supported()),
        text,
    );
}

fn log_warning(text: &str) {
    log_with(
        &warning_symbol(color_output_enabled(), unicode_glyphs_supported()),
        text,
    );
}

fn log_error(text: &str) {
    log_with(
        &error_symbol(color_output_enabled(), unicode_glyphs_supported()),
        text,
    );
}

static SESSION: AtomicBool = AtomicBool::new(false);
static FRAME: AtomicUsize = AtomicUsize::new(0);

struct Step {
    title: String,
    details: Vec<String>,
    started: Instant,
    drawn: usize,
}

static STEP: Mutex<Option<Step>> = Mutex::new(None);
static TICKER: Mutex<Option<(Arc<AtomicBool>, JoinHandle<()>)>> = Mutex::new(None);

fn detail_key(detail: &str) -> String {
    let mut words = detail.split_whitespace();
    let first = words.next().unwrap_or_default();
    match words.next() {
        Some(second) if !second.starts_with('[') => format!("{first} {second}"),
        _ => first.to_string(),
    }
}

fn upsert_detail(details: &mut Vec<String>, detail: &str) {
    let detail = detail.trim();
    if detail.is_empty() || details.iter().any(|existing| existing == detail) {
        return;
    }
    let key = detail_key(detail);
    if let Some(existing) = details
        .iter_mut()
        .find(|existing| detail_key(existing) == key)
    {
        *existing = detail.to_string();
    } else {
        details.push(detail.to_string());
    }
    while details.len() > 8 {
        details.remove(0);
    }
}

fn wrap_text(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return vec![text.to_string()];
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let candidate = if current.is_empty() {
            word.to_string()
        } else {
            format!("{current} {word}")
        };
        if display_width(&candidate) <= width {
            current = candidate;
        } else {
            if !current.is_empty() {
                lines.push(current);
            }
            current = truncate_to_width(word, width);
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn block_lines(step: &Step, failed: bool) -> Vec<String> {
    let width = terminal_width().unwrap_or(80).max(24);
    let elapsed = step.started.elapsed().as_secs();
    let title = if failed {
        format!("\x1b[31m{}\x1b[0m  {}", glyph("■", "x"), step.title)
    } else {
        let frames: &[&str] = if unicode_supported() {
            &["◒", "◐", "◓", "◑"]
        } else {
            &["-", "\\", "|", "/"]
        };
        let frame = frames[FRAME.load(Ordering::Relaxed) % frames.len()];
        let suffix = if elapsed >= 2 {
            format!("  \x1b[90m{elapsed}s\x1b[0m")
        } else {
            String::new()
        };
        format!(
            "\x1b[38;2;255;130;50m{frame}\x1b[0m  {}{suffix}",
            step.title
        )
    };
    let mut lines = vec![truncate_to_width(&title, width - 1)];
    for detail in &step.details {
        for wrapped in wrap_text(detail, width.saturating_sub(6)) {
            lines.push(format!("\x1b[90m{}  {wrapped}\x1b[0m", rail_glyph()));
        }
    }
    lines
}

fn draw_block(step: &mut Step, failed: bool) {
    let lines = block_lines(step, failed);
    let mut out = String::new();
    if step.drawn > 1 {
        out.push_str(&format!("\x1b[{}A", step.drawn - 1));
    }
    let total = lines.len().max(step.drawn);
    for index in 0..total {
        out.push_str("\r\x1b[2K");
        if let Some(line) = lines.get(index) {
            out.push_str(line);
        }
        if index + 1 < total {
            out.push('\n');
        }
    }
    if total > lines.len() {
        out.push_str(&format!("\x1b[{}A", total - lines.len()));
    }
    step.drawn = lines.len();
    write_best_effort_to(&mut io::stderr().lock(), &out);
}

fn clear_block(step: &mut Step) {
    if step.drawn == 0 {
        return;
    }
    let mut out = String::new();
    if step.drawn > 1 {
        out.push_str(&format!("\x1b[{}A", step.drawn - 1));
    }
    for index in 0..step.drawn {
        out.push_str("\r\x1b[2K");
        if index + 1 < step.drawn {
            out.push('\n');
        }
    }
    if step.drawn > 1 {
        out.push_str(&format!("\x1b[{}A", step.drawn - 1));
    }
    out.push('\r');
    step.drawn = 0;
    write_best_effort_to(&mut io::stderr().lock(), &out);
}

fn start_ticker() {
    let mut ticker = TICKER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if ticker.is_some() {
        return;
    }
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let handle = std::thread::spawn(move || {
        while !flag.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(100));
            if flag.load(Ordering::Relaxed) {
                break;
            }
            FRAME.fetch_add(1, Ordering::Relaxed);
            if let Ok(mut guard) = STEP.lock()
                && let Some(step) = guard.as_mut()
            {
                draw_block(step, false);
            }
        }
    });
    *ticker = Some((stop, handle));
}

fn stop_ticker() {
    let ticker = TICKER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some((stop, handle)) = ticker {
        stop.store(true, Ordering::Relaxed);
        let _ = handle.join();
    }
}

fn take_step() -> Option<Step> {
    stop_ticker();
    STEP.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
}

pub fn header(title: &str) {
    SESSION.store(true, Ordering::Relaxed);
    if interactive_terminal() {
        prompt_intro(&fit(title, 3));
    } else {
        emit_line(&fit(title, 0));
    }
}

pub fn subtitle(detail: &str) {
    if interactive_terminal() {
        for line in wrap_text(detail, terminal_width().unwrap_or(80).saturating_sub(6)) {
            write_best_effort_to(
                &mut io::stderr().lock(),
                &format!("\x1b[90m{}  {line}\x1b[0m\n", rail_glyph()),
            );
        }
        write_best_effort_to(
            &mut io::stderr().lock(),
            &format!("\x1b[90m{}\x1b[0m\n", rail_glyph()),
        );
    } else {
        emit_line(&fit(detail, 0));
    }
}

pub fn bootstrap_summaries() {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::Relaxed) {
        return;
    }
    for (key, phase) in [
        ("NEON_RELEASE_SUMMARY", "Release"),
        ("NEON_PATH_SUMMARY", "PATH"),
    ] {
        if let Ok(summary) = std::env::var(key)
            && !summary.trim().is_empty()
        {
            phase_done(phase, summary.trim());
        }
    }
}

pub fn status_live(phase: &str, detail: &str) {
    if !interactive_terminal() {
        let mut guard = STEP
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match guard.as_mut() {
            Some(step) if step.title == phase => upsert_detail(&mut step.details, detail),
            _ => {
                *guard = Some(Step {
                    title: phase.to_string(),
                    details: vec![detail.to_string()],
                    started: Instant::now(),
                    drawn: 0,
                });
            }
        }
        return;
    }
    {
        let mut guard = STEP
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match guard.as_mut() {
            Some(step) if step.title == phase => {
                upsert_detail(&mut step.details, detail);
                draw_block(step, false);
            }
            _ => {
                if let Some(mut previous) = guard.take() {
                    clear_block(&mut previous);
                    drop(guard);
                    log_step(&previous.title);
                    guard = STEP
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
                let mut step = Step {
                    title: phase.to_string(),
                    details: Vec::new(),
                    started: Instant::now(),
                    drawn: 0,
                };
                upsert_detail(&mut step.details, detail);
                draw_block(&mut step, false);
                *guard = Some(step);
            }
        }
    }
    start_ticker();
}

pub fn detail(text: &str) {
    if let Ok(mut guard) = STEP.lock()
        && let Some(step) = guard.as_mut()
    {
        upsert_detail(&mut step.details, text);
        if interactive_terminal() {
            draw_block(step, false);
        }
    }
}

pub fn clear_live() {}

fn collapse(phase: &str, summary: &str, kind: &str) {
    let step = take_step();
    let elapsed = step
        .as_ref()
        .filter(|step| step.title == phase)
        .map(|step| step.started.elapsed().as_secs_f64())
        .filter(|secs| *secs >= 10.0);
    let summary = match elapsed {
        Some(secs) => format!("{summary}  ({secs:.1}s)"),
        None => summary.to_string(),
    };
    if interactive_terminal() {
        if let Some(mut step) = step {
            clear_block(&mut step);
        }
        let line = format!("{phase}  {}", fit(&summary, phase.len() + 5));
        match kind {
            "warn" => log_warning(&line),
            "info" => log_info(&line),
            _ => log_step(&line),
        }
    } else {
        emit_line(&format!("{phase}  {summary}"));
    }
}

pub fn phase_done(phase: &str, summary: &str) {
    collapse(phase, summary, "done");
}

pub fn phase_info(phase: &str, summary: &str) {
    collapse(phase, summary, "info");
}

pub fn phase_warn(phase: &str, summary: &str) {
    let active_matches = STEP
        .lock()
        .is_ok_and(|guard| guard.as_ref().is_some_and(|step| step.title == phase));
    if active_matches || !interactive_terminal() {
        collapse(phase, summary, "warn");
    } else {
        log_warning(&format!("{phase}  {}", fit(summary, phase.len() + 5)));
    }
}

pub fn outro(msg: &str) {
    if let Some(mut step) = take_step()
        && interactive_terminal()
    {
        clear_block(&mut step);
    }
    SESSION.store(false, Ordering::Relaxed);
    if interactive_terminal() {
        prompt_outro(&fit(msg, 3));
    } else {
        emit_line(&fit(msg, 0));
    }
}

pub fn fail_session(error: &str, log_path: &Path) -> bool {
    if !SESSION.load(Ordering::Relaxed) {
        return false;
    }
    SESSION.store(false, Ordering::Relaxed);
    let step = take_step();
    let mut log = String::new();
    if let Some(step) = &step {
        log.push_str(&format!("step: {}\n", step.title));
        for detail in &step.details {
            log.push_str(&format!("detail: {detail}\n"));
        }
    }
    log.push_str(&format!("error: {error}\n"));
    let log_written = std::fs::write(log_path, log).is_ok();
    if interactive_terminal() {
        if let Some(mut step) = step {
            draw_block(&mut step, true);
            write_best_effort_to(&mut io::stderr().lock(), "\n");
            for line in wrap_text(error, terminal_width().unwrap_or(80).saturating_sub(6)) {
                write_best_effort_to(
                    &mut io::stderr().lock(),
                    &format!("\x1b[90m{}  {line}\x1b[0m\n", rail_glyph()),
                );
            }
        } else {
            for line in wrap_text(error, terminal_width().unwrap_or(80).saturating_sub(6)) {
                log_error(&line);
            }
        }
        write_best_effort_to(
            &mut io::stderr().lock(),
            &format!(
                "\x1b[90m{}  Staging was discarded. Existing installation and config snapshots were not deleted.\x1b[0m\n",
                rail_glyph()
            ),
        );
        if log_written {
            write_best_effort_to(
                &mut io::stderr().lock(),
                &format!(
                    "\x1b[90m{}  Log: {}\x1b[0m\n",
                    rail_glyph(),
                    log_path.display()
                ),
            );
        }
        prompt_outro_cancel("Stopped. Fix the cause above, then re-run.");
    } else {
        if let Some(step) = step {
            emit_line(&format!("{}  failed", step.title));
            for detail in &step.details {
                emit_line(&format!("  {detail}"));
            }
        }
        emit_line(&format!("error: {error}"));
        emit_line(
            "Staging was discarded. Existing installation and config snapshots were not deleted.",
        );
        if log_written {
            emit_line(&format!("Log: {}", log_path.display()));
        }
        emit_line("Stopped. Fix the cause above, then re-run.");
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    struct BrokenPipe;

    impl Write for BrokenPipe {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed"))
        }
    }

    #[test]
    fn truncates_to_terminal_width_without_splitting_wide_chars() {
        assert_eq!(truncate_to_width("short", 10), "short");
        assert_eq!(truncate_to_width("abcdefghij", 5), "abcd…");
        assert_eq!(display_width(&truncate_to_width("你好世界你好", 5)), 5);
        assert_eq!(truncate_to_width("abc", 1), "…");
        assert_eq!(truncate_to_width("abc", 0), "");
        assert_eq!(parse_columns(Some("120")), Some(120));
        assert_eq!(parse_columns(Some("")), None);
        assert_eq!(parse_columns(Some("0")), None);
        assert_eq!(parse_columns(Some("wide")), None);
    }

    #[test]
    fn broken_pipe_never_panics() {
        write_best_effort_to(&mut BrokenPipe, "doctor output\n");
        let mut sink: Vec<u8> = Vec::new();
        write_best_effort_to(&mut sink, "ok\n");
        assert_eq!(sink, b"ok\n");
    }

    #[test]
    fn detail_updates_replace_progress_for_same_item() {
        let mut details = Vec::new();
        upsert_detail(
            &mut details,
            "mpv.exe [████░░░░] 50%  10 MB / 20 MB  2 MB/s",
        );
        upsert_detail(
            &mut details,
            "mpv.exe [████████] 100%  20 MB / 20 MB  2 MB/s",
        );
        upsert_detail(&mut details, "extracting mpv.exe...");
        upsert_detail(&mut details, "verifying scripts/ModernZ/main.lua...");
        upsert_detail(&mut details, "verifying fonts/Inter.ttf...");
        assert_eq!(details.len(), 4);
        assert!(details[0].contains("100%"));
    }

    #[test]
    fn detail_history_is_bounded() {
        let mut details = Vec::new();
        for index in 0..20 {
            upsert_detail(&mut details, &format!("item{index} done"));
        }
        assert_eq!(details.len(), 8);
        assert_eq!(details[0], "item12 done");
    }

    #[test]
    fn wraps_long_detail_lines() {
        let lines = wrap_text("one two three four five", 9);
        assert_eq!(lines, vec!["one two", "three", "four five"]);
    }

    #[test]
    fn interactive_terminal_windows_matrix() {
        assert!(interactive_terminal_mode(true, true, false, None, true));
        assert!(interactive_terminal_mode(
            true,
            true,
            false,
            Some("dumb"),
            true
        ));
        assert!(!interactive_terminal_mode(true, true, false, None, false));
        assert!(!interactive_terminal_mode(true, false, false, None, true));
        assert!(!interactive_terminal_mode(true, true, true, None, true));
    }

    #[test]
    fn interactive_terminal_unix_matrix() {
        assert!(interactive_terminal_mode(
            false,
            true,
            false,
            Some("xterm-256color"),
            true
        ));
        assert!(!interactive_terminal_mode(
            false,
            true,
            false,
            Some("dumb"),
            true
        ));
        assert!(!interactive_terminal_mode(false, true, false, None, true));
        assert!(!interactive_terminal_mode(
            false,
            false,
            false,
            Some("xterm"),
            true
        ));
        assert!(!interactive_terminal_mode(
            false,
            true,
            true,
            Some("xterm"),
            true
        ));
    }

    #[test]
    fn prompt_frame_bytes_are_exact() {
        assert_eq!(
            intro_text("Neon (beta)", true, true),
            "\x1b[38;5;8m┌\x1b[0m  Neon (beta)\n\x1b[38;5;8m│\x1b[0m\n"
        );
        assert_eq!(intro_text("Neon", false, false), "T  Neon\n|\n");
        assert_eq!(
            outro_text("Ready.", true, true),
            "\x1b[38;5;8m└\x1b[0m  Ready.\n"
        );
        assert_eq!(outro_text("Ready.", false, false), "\u{2014}  Ready.\n");
        assert_eq!(
            outro_cancel_text("Stopped.", true, true),
            "\x1b[38;5;8m└\x1b[0m  \x1b[31mStopped.\x1b[0m\n"
        );
        assert_eq!(
            outro_cancel_text("Stopped.", false, false),
            "\u{2014}  Stopped.\n"
        );
    }

    #[test]
    fn prompt_log_bytes_are_exact() {
        assert_eq!(
            log_text(&step_symbol(true, true), "Release  v1", true, true),
            "\x1b[32m◇\x1b[0m  Release  v1\n\x1b[38;5;8m│\x1b[0m  \n"
        );
        assert_eq!(
            log_text(&info_symbol(true, true), "PATH  ok", true, true),
            "\x1b[38;5;208m●\x1b[0m  PATH  ok\n\x1b[38;5;8m│\x1b[0m  \n"
        );
        assert_eq!(
            log_text(&warning_symbol(true, true), "Config  kept", true, true),
            "\x1b[38;5;208m▲\x1b[0m  Config  kept\n\x1b[38;5;8m│\x1b[0m  \n"
        );
        assert_eq!(
            log_text(&error_symbol(true, true), "missing", true, true),
            "\x1b[31m■\x1b[0m  missing\n\x1b[38;5;8m│\x1b[0m  \n"
        );
        assert_eq!(
            log_text(&step_symbol(false, false), "first\nsecond", false, false),
            "o  first\n|  second\n|  \n"
        );
        assert_eq!(
            log_text(&step_symbol(false, false), "", false, false),
            "o  \n"
        );
        assert_eq!(info_symbol(false, false), "*");
        assert_eq!(warning_symbol(false, false), "!");
        assert_eq!(error_symbol(false, false), "x");
    }
}
