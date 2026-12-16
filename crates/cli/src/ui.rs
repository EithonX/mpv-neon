use std::io::{self, IsTerminal, Write};

pub fn is_tty() -> bool {
    io::stdout().is_terminal()
}

pub fn ansi_enabled() -> bool {
    is_tty() && std::env::var_os("NO_COLOR").is_none()
}

pub fn header(title: &str) {
    if ansi_enabled() {
        println!("\x1b[33m┌\x1b[0m  \x1b[1m{title}\x1b[0m");
    } else {
        println!("┌  {title}");
    }
    let _ = io::stdout().flush();
}

pub fn subtitle(detail: &str) {
    if ansi_enabled() {
        println!("\x1b[90m│\x1b[0m  \x1b[90m{detail}\x1b[0m");
    } else {
        println!("│  {detail}");
    }
    let _ = io::stdout().flush();
}

pub fn status_live(phase: &str, detail: &str) {
    if !is_tty() {
        return;
    }
    let mut out = io::stdout();
    if ansi_enabled() {
        let _ = write!(out, "\r\x1b[2K\x1b[33m◇\x1b[0m  {phase:<13} {detail}");
    } else {
        let _ = write!(out, "\r\x1b[2K◇  {phase:<13} {detail}");
    }
    let _ = out.flush();
}

pub fn clear_live() {
    if !is_tty() {
        return;
    }
    let mut out = io::stdout();
    let _ = write!(out, "\r\x1b[2K");
    let _ = out.flush();
}

pub fn phase_done(phase: &str, summary: &str) {
    clear_live();
    if ansi_enabled() {
        println!("\x1b[32m●\x1b[0m  {phase:<13} {summary}");
    } else {
        println!("●  {phase:<13} {summary}");
    }
    let _ = io::stdout().flush();
}

pub fn phase_info(phase: &str, summary: &str) {
    clear_live();
    if ansi_enabled() {
        println!("\x1b[90m○\x1b[0m  {phase:<13} {summary}");
    } else {
        println!("○  {phase:<13} {summary}");
    }
    let _ = io::stdout().flush();
}

pub fn phase_warn(phase: &str, summary: &str) {
    clear_live();
    if ansi_enabled() {
        println!("\x1b[33m◆\x1b[0m  {phase:<13} {summary}");
    } else {
        println!("◆  {phase:<13} {summary}");
    }
    let _ = io::stdout().flush();
}

pub fn outro(msg: &str) {
    clear_live();
    if ansi_enabled() {
        println!("\x1b[32m└\x1b[0m  {msg}");
    } else {
        println!("└  {msg}");
    }
    let _ = io::stdout().flush();
}
