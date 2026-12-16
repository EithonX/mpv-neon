use std::io::{self, IsTerminal, Write};

pub fn ansi_enabled() -> bool {
    io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
}

pub fn header(title: &str) {
    if ansi_enabled() {
        println!("\x1b[33m┌\x1b[0m  \x1b[1m{title}\x1b[0m\n\x1b[90m│\x1b[0m");
    } else {
        println!("┌  {title}\n│");
    }
    let _ = io::stdout().flush();
}

pub fn section(title: &str) {
    if ansi_enabled() {
        println!("\x1b[90m│\x1b[0m\n\x1b[33m◇\x1b[0m  \x1b[1m{title}\x1b[0m");
    } else {
        println!("│\n◇  {title}");
    }
    let _ = io::stdout().flush();
}

pub fn ok(msg: &str) {
    if ansi_enabled() {
        println!("\x1b[90m│\x1b[0m  \x1b[32m●\x1b[0m {msg}");
    } else {
        println!("│  ● {msg}");
    }
    let _ = io::stdout().flush();
}

pub fn info(msg: &str) {
    if ansi_enabled() {
        println!("\x1b[90m│\x1b[0m  \x1b[90m○\x1b[0m {msg}");
    } else {
        println!("│  ○ {msg}");
    }
    let _ = io::stdout().flush();
}

pub fn warn(msg: &str) {
    if ansi_enabled() {
        println!("\x1b[90m│\x1b[0m  \x1b[33m◆\x1b[0m {msg}");
    } else {
        println!("│  ◆ {msg}");
    }
    let _ = io::stdout().flush();
}

pub fn outro(msg: &str) {
    if ansi_enabled() {
        println!("\x1b[90m│\x1b[0m\n\x1b[32m└\x1b[0m  {msg}");
    } else {
        println!("│\n└  {msg}");
    }
    let _ = io::stdout().flush();
}
