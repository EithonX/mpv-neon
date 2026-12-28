use crate::ui::{self, InlinePrompt, Line, Tone};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use std::io::{self, Write};
use unicode_width::UnicodeWidthStr;

pub fn confirm(
    title: &str,
    lines: &[String],
    accept: &str,
    yes: bool,
    purge: bool,
) -> Result<bool, String> {
    if yes {
        return Ok(true);
    }
    if !ui::can_prompt() {
        return Err("Confirmation required. Nothing was changed. Add --yes to the same command to confirm unattended.".into());
    }
    if purge || !ui::interactive_prompt() {
        return confirm_text(title, lines, purge);
    }
    let mut prompt = InlinePrompt::open().map_err(|e| format!("Cannot open confirmation: {e}"))?;
    let mut accepted = false;
    loop {
        let mut frame = vec![Line::new(title, Tone::Heading), Line::new("", Tone::Normal)];
        for line in lines {
            frame.push(Line::new(line, Tone::Normal));
        }
        frame.extend([
            Line::new("", Tone::Normal),
            Line::new(
                format!(
                    "{}  Keep unchanged",
                    if accepted { " " } else { ui::glyph("›", ">") }
                ),
                if accepted { Tone::Normal } else { Tone::Focus },
            ),
            Line::new(
                format!(
                    "{}  {accept}",
                    if accepted { ui::glyph("›", ">") } else { " " }
                ),
                if accepted { Tone::Focus } else { Tone::Warning },
            ),
            Line::new("", Tone::Normal),
            Line::new(
                format!(
                    "{} move  Enter select  Esc cancel",
                    ui::glyph("↑↓", "Up/Down")
                ),
                Tone::Muted,
            ),
        ]);
        let (width, height) = InlinePrompt::size();
        if frame.len() > height.saturating_sub(2)
            || std::iter::once(title)
                .chain(lines.iter().map(String::as_str))
                .any(|line| line.contains('\n') || ui::sanitize_text(line).width() >= width)
            || accept.width() + 3 >= width
        {
            drop(prompt);
            return confirm_text(title, lines, false);
        }
        prompt.draw(&frame).map_err(|e| e.to_string())?;
        match event::read().map_err(|e| e.to_string())? {
            Event::Key(key) if key.kind == KeyEventKind::Press => match key.code {
                KeyCode::Esc | KeyCode::Char('n' | 'N') => return Ok(false),
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    return Ok(false);
                }
                KeyCode::Up | KeyCode::Down => accepted = !accepted,
                KeyCode::Enter => return Ok(accepted),
                _ => {}
            },
            _ => {}
        }
    }
}

fn confirm_text(title: &str, lines: &[String], purge: bool) -> Result<bool, String> {
    ui::error_line(title);
    for line in lines {
        ui::error_line(line);
    }
    let prompt = if purge {
        "Type purge to confirm: "
    } else {
        "Continue? [y/N] "
    };
    if ui::interactive_text_prompt() {
        return confirm_interactive_text(purge, prompt);
    }
    let mut output = io::stderr().lock();
    write!(output, "{prompt}")
        .and_then(|()| output.flush())
        .map_err(|e| e.to_string())?;
    drop(output);
    let mut answer = String::new();
    if io::stdin()
        .read_line(&mut answer)
        .map_err(|e| e.to_string())?
        == 0
    {
        return Ok(false);
    }
    Ok(approved_text(&answer, purge))
}

// Keep full disclosure visible in a narrow terminal or for typed purge.
// Unlike the selectable prompt, this never redraws or truncates the review.
fn confirm_interactive_text(purge: bool, prompt: &str) -> Result<bool, String> {
    struct RawMode;
    impl Drop for RawMode {
        fn drop(&mut self) {
            let _ = crossterm::terminal::disable_raw_mode();
        }
    }
    crossterm::terminal::enable_raw_mode().map_err(|e| e.to_string())?;
    let _raw = RawMode;
    let mut answer = String::new();
    // Bound typed input and never approve a truncated answer.
    let mut overflow = false;
    let mut output = io::stderr().lock();
    write!(output, "Esc cancel  {prompt}").map_err(|e| e.to_string())?;
    output.flush().map_err(|e| e.to_string())?;
    let result = loop {
        match event::read().map_err(|e| e.to_string())? {
            Event::Key(key) if key.kind == KeyEventKind::Press => match key.code {
                KeyCode::Esc => break false,
                KeyCode::Char('c' | 'd') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    break false;
                }
                KeyCode::Enter => break !overflow && approved_text(&answer, purge),
                KeyCode::Char('j') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    break !overflow && approved_text(&answer, purge);
                }
                KeyCode::Backspace if !overflow && answer.pop().is_some() => {
                    write!(output, "\x08 \x08").map_err(|e| e.to_string())?;
                    output.flush().map_err(|e| e.to_string())?;
                }
                KeyCode::Char(ch)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                        && !ch.is_control() =>
                {
                    if answer.chars().count() < 64 && !overflow {
                        answer.push(ch);
                        write!(output, "{ch}").map_err(|e| e.to_string())?;
                        output.flush().map_err(|e| e.to_string())?;
                    } else {
                        overflow = true;
                    }
                }
                _ => {}
            },
            _ => {}
        }
    };
    write!(output, "\r\n").map_err(|e| e.to_string())?;
    output.flush().map_err(|e| e.to_string())?;
    Ok(result)
}

fn approved_text(answer: &str, purge: bool) -> bool {
    if purge {
        answer.trim() == "purge"
    } else {
        matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_deliberate_consent() {
        for value in ["", " ", "n", "no", "anything", "purge", "\x1b"] {
            assert!(!approved_text(value, false));
        }
        assert!(approved_text("y\n", false));
        assert!(approved_text("YES", false));
        assert!(!approved_text("yes", true));
        assert!(!approved_text("PURGE", true));
        assert!(approved_text("purge\n", true));
    }
}
