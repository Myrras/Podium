//! Voice for the assistant: speech-to-text with whisper.cpp's `whisper-cli`
//! and read-aloud with macOS `say`. Both run on this machine, so what the user
//! dictates and the replies read back (ticket content included) never leave it.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

use crate::error::{CoreError, CoreResult};

/// The whisper model, relative to Podium's app data dir.
pub const MODEL_FILE: &str = "whisper/ggml-base.bin";
const MODEL_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.bin";
const WHISPER_BIN: &str = "whisper-cli";

/// The `say` process reading the last reply, so the next one (or a stop) can
/// cut it off. One speaker per machine, hence a static and not orchestrator state.
static SPEAKING: Mutex<Option<Child>> = Mutex::new(None);

/// Transcribe a recording (a WAV file's bytes) with the model at `model`.
/// Returns the text, empty when nothing was said.
pub async fn transcribe(wav: Vec<u8>, model: PathBuf) -> CoreResult<String> {
    tokio::task::spawn_blocking(move || {
        check_model(&model)?;
        let bin = whisper_binary().ok_or_else(|| {
            CoreError::Voice(
                "whisper.cpp is not installed: run `brew install whisper-cpp`, then try again."
                    .to_string(),
            )
        })?;
        run_whisper(&bin, &wav, &model)
    })
    .await
    .map_err(|_| CoreError::Voice("The transcription stopped unexpectedly.".to_string()))?
}

fn check_model(model: &Path) -> CoreResult<()> {
    if model.is_file() {
        return Ok(());
    }
    Err(CoreError::Voice(format!(
        "No whisper model at {}. Download one with: curl -L --create-dirs -o \"{}\" {MODEL_URL}",
        model.display(),
        model.display(),
    )))
}

/// `whisper-cli`'s absolute path, looked up through the login shell: an app
/// started from Finder does not have Homebrew's `bin` on its `PATH`.
fn whisper_binary() -> Option<PathBuf> {
    let out =
        crate::platform::run_shell_stdout(&crate::platform::command_exists_query(WHISPER_BIN))?;
    // Last line: an interactive shell's rc files may print before it.
    out.lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .map(PathBuf::from)
}

fn run_whisper(bin: &Path, wav: &[u8], model: &Path) -> CoreResult<String> {
    check_model(model)?;
    let file = std::env::temp_dir().join(format!("podium-voice-{}.wav", uuid::Uuid::new_v4()));
    std::fs::write(&file, wav)?;
    let mut cmd = Command::new(bin);
    cmd.arg("-m")
        .arg(model)
        .arg("-f")
        .arg(&file)
        .args(["-l", "auto", "-nt", "-np"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::platform::hide_console_window(&mut cmd);
    let output = cmd.output();
    let _ = std::fs::remove_file(&file);
    let output = output?;
    if !output.status.success() {
        return Err(CoreError::Voice(
            "whisper.cpp could not transcribe the recording.".to_string(),
        ));
    }
    Ok(clean_transcript(&String::from_utf8_lossy(&output.stdout)))
}

/// whisper's text without its `[BLANK_AUDIO]`-style markers, on one line.
fn clean_transcript(out: &str) -> String {
    let mut text = String::new();
    let mut depth = 0u32;
    for c in out.chars() {
        match c {
            '[' => depth += 1,
            ']' if depth > 0 => depth -= 1,
            _ if depth == 0 => text.push(c),
            _ => {}
        }
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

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
    fn transcript_drops_markers_and_joins_lines() {
        assert_eq!(
            clean_transcript(" [BLANK_AUDIO]\n Zet hem op\n  info klant nodig. \n"),
            "Zet hem op info klant nodig."
        );
        assert_eq!(clean_transcript("[ Silence ]\n"), "");
    }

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

    #[test]
    fn a_missing_model_says_where_to_put_it() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join(MODEL_FILE);
        let err = run_whisper(Path::new("whisper-cli"), b"RIFF", &model).unwrap_err();
        let msg = err.to_string();
        assert!(matches!(err, CoreError::Voice(_)));
        assert!(msg.contains(&model.display().to_string()), "{msg}");
        assert!(msg.contains("curl"), "{msg}");
    }

    #[cfg(unix)]
    #[test]
    fn runs_whisper_on_a_temp_wav_and_cleans_its_output() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("model.bin");
        std::fs::write(&model, b"fake").unwrap();
        // Stands in for whisper-cli: checks the argument order and that the
        // WAV exists while it runs, and records its path.
        let bin = dir.path().join("fake-whisper");
        let seen = dir.path().join("seen");
        std::fs::write(
            &bin,
            format!(
                "#!/bin/sh\n[ \"$1\" = -m ] && [ \"$3\" = -f ] && [ -f \"$4\" ] || exit 3\n\
                 echo \"$4\" > '{}'\necho ' [BLANK_AUDIO]'\necho ' Hallo wereld'\n",
                seen.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(run_whisper(&bin, b"RIFF", &model).unwrap(), "Hallo wereld");
        let wav = std::fs::read_to_string(&seen).unwrap();
        assert!(
            !Path::new(wav.trim()).exists(),
            "the temp WAV is removed after the run"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_whisper_is_a_voice_error() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("model.bin");
        std::fs::write(&model, b"fake").unwrap();
        let err = run_whisper(Path::new("false"), b"RIFF", &model).unwrap_err();
        assert!(matches!(err, CoreError::Voice(_)), "{err}");
    }
}
