//! Read-aloud for the assistant, with macOS `say`. It runs on this machine, so
//! the replies read out (ticket content included) never leave it.

use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

use crate::error::{CoreError, CoreResult};

/// The `say` process reading the last reply, so the next one (or a stop) can
/// cut it off. One speaker per machine, hence a static and not orchestrator state.
static SPEAKING: Mutex<Option<Child>> = Mutex::new(None);

/// Read `text` aloud, cutting off whatever is still being read. An empty
/// `text` (after [`speakable`]) only stops.
pub fn speak(text: &str) -> CoreResult<()> {
    let mut current = SPEAKING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(mut child) = current.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let text = speakable(text);
    if text.is_empty() {
        return Ok(());
    }
    // On stdin, not argv: no length limit, and a leading `-` is not an option.
    let mut child = Command::new("say")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                CoreError::Voice("Read-aloud needs macOS: `say` was not found.".to_string())
            }
            _ => CoreError::Io(e),
        })?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes())?;
    }
    *current = Some(child);
    Ok(())
}

/// A markdown reply as plain text worth hearing: code blocks, HTML tags, link
/// targets and markup characters dropped.
pub fn speakable(text: &str) -> String {
    let mut prose = String::new();
    let mut in_fence = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if !in_fence {
            prose.push_str(line.trim_start_matches(['#', '>', '-', ' ', '\t']));
            prose.push('\n');
        }
    }
    let mut out = String::new();
    let mut chars = prose.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' | '`' | '|' | '[' => {}
            // `](url)`: keep the label, drop the target.
            ']' if chars.peek() == Some(&'(') => {
                for c in chars.by_ref() {
                    if c == ')' {
                        break;
                    }
                }
            }
            '<' if chars
                .peek()
                .is_some_and(|n| n.is_ascii_alphabetic() || *n == '/') =>
            {
                for c in chars.by_ref() {
                    if c == '>' {
                        break;
                    }
                }
            }
            _ => out.push(c),
        }
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speakable_keeps_prose_only() {
        let reply = "## Ticket 1\n\
            **Klant** vraagt naar [de export](https://example.test/x).\n\
            - `status`: open\n\
            ```html\n<p>Concept</p>\n```\n\
            Draft <strong>ready</strong>.";
        assert_eq!(
            speakable(reply),
            "Ticket 1\nKlant vraagt naar de export.\nstatus: open\nDraft ready."
        );
    }
}
