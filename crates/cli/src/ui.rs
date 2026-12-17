use std::io::{self, IsTerminal, Write};

pub fn is_tty() -> bool {
    io::stdout().is_terminal()
}

pub fn ansi_enabled() -> bool {
    is_tty() && std::env::var_os("NO_COLOR").is_none()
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

pub fn header(title: &str) {
    let title = fit(title, 3);
    if ansi_enabled() {
        emit_line(&format!("\x1b[33m┌\x1b[0m  \x1b[1m{title}\x1b[0m"));
    } else {
        emit_line(&format!("┌  {title}"));
    }
}

pub fn subtitle(detail: &str) {
    let detail = fit(detail, 3);
    if ansi_enabled() {
        emit_line(&format!("\x1b[90m│\x1b[0m  \x1b[90m{detail}\x1b[0m"));
    } else {
        emit_line(&format!("│  {detail}"));
    }
}

pub fn status_live(phase: &str, detail: &str) {
    if !is_tty() {
        return;
    }
    let width = terminal_width().unwrap_or(80);
    let detail = truncate_to_width(detail, width.saturating_sub(18));
    let line = if ansi_enabled() {
        format!("\r\x1b[2K\x1b[33m◇\x1b[0m  {phase:<13} {detail}")
    } else {
        format!("\r\x1b[2K◇  {phase:<13} {detail}")
    };
    print_text(&line);
}

pub fn clear_live() {
    if !is_tty() {
        return;
    }
    print_text("\r\x1b[2K");
}

fn phase(symbol: &str, color: &str, phase: &str, summary: &str) {
    clear_live();
    let summary = fit(summary, 17);
    if ansi_enabled() {
        emit_line(&format!(
            "\x1b[{color}m{symbol}\x1b[0m  {phase:<13} {summary}"
        ));
    } else {
        emit_line(&format!("{symbol}  {phase:<13} {summary}"));
    }
}

pub fn phase_done(phase_name: &str, summary: &str) {
    phase("●", "32", phase_name, summary);
}

pub fn phase_info(phase_name: &str, summary: &str) {
    phase("○", "90", phase_name, summary);
}

pub fn phase_warn(phase_name: &str, summary: &str) {
    phase("◆", "33", phase_name, summary);
}

pub fn outro(msg: &str) {
    clear_live();
    let msg = fit(msg, 3);
    if ansi_enabled() {
        emit_line(&format!("\x1b[32m└\x1b[0m  {msg}"));
    } else {
        emit_line(&format!("└  {msg}"));
    }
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
}
