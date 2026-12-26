use crate::ui::{self, InlinePrompt, Line, Tone};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use std::io::{self, Write};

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
        ui::error_line(title);
        for line in lines {
            ui::error_line(line);
        }
        let prompt = if purge {
            "Type purge to confirm: "
        } else {
            "Continue? [y/N] "
        };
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
        return Ok(approved_text(&answer, purge));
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
        // A very short terminal must still show the target, scope and consent.
        if frame.len() > InlinePrompt::size().1.saturating_sub(2) {
            drop(prompt);
            ui::error_line(title);
            for line in lines {
                ui::error_line(line);
            }
            let mut output = io::stderr().lock();
            write!(output, "Continue? [y/N] ")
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
            return Ok(approved_text(&answer, false));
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
