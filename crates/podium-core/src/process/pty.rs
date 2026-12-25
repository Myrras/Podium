//! PTY-backed process: spawn, stream output, write stdin, resize, stop.

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
#[cfg(unix)]
use std::time::Duration;

use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use tokio::sync::broadcast;

use crate::error::{CoreError, CoreResult};
use crate::platform::WslBackend;
use crate::process::scrollback::ScrollbackBuffer;
use crate::process::{ProcessKind, ProcessSpec};

const LOCK_POISONED: &str = "pty lock poisoned";

/// The default terminal command on Unix and the WSL backend
/// (`src-tauri`'s `terminal_default_command`): the wrapper shell execs an
/// interactive shell, so the PTY child is that shell.
pub const INTERACTIVE_SHELL_COMMAND: &str = "exec \"$SHELL\" -i";
#[cfg(all(unix, not(test)))]
const STOP_GRACE: Duration = Duration::from_secs(5);
/// A login shell that is still starting ignores the SIGTERM, and many tests
/// stop an agent that early: each of them would wait this long.
#[cfg(all(unix, test))]
const STOP_GRACE: Duration = Duration::from_millis(500);

/// A chunk of raw PTY output tagged with its scrollback sequence number.
#[derive(Debug, Clone)]
pub struct TermChunk {
    pub seq: u64,
    pub bytes: Vec<u8>,
}

/// Callback invoked (from a dedicated wait-thread) when the child exits.
pub type ExitCallback = Box<dyn FnOnce(Option<i32>) + Send>;

/// A live process attached to a PTY.
///
/// Output is pumped on a blocking reader thread: every chunk is appended to
/// the shared [`ScrollbackBuffer`] and broadcast as a [`TermChunk`] *under
/// the same lock*, so sequence numbers observed by subscribers are always
/// consistent with the scrollback contents.
pub struct PtyProcess {
    master: Mutex<Box<dyn MasterPty + Send>>,
    // Shared with the reader thread on Windows, which answers ConPTY's
    // startup cursor-position query through it (see `CursorHandshake`).
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    // Windows stop() terminates the child through this handle (no process
    // groups); Unix stops the whole group via killpg and never touches it.
    #[cfg(windows)]
    killer: Mutex<Box<dyn portable_pty::ChildKiller + Send + Sync>>,
    pid: u32,
    /// A terminal running [`INTERACTIVE_SHELL_COMMAND`]: its foreground
    /// group is the shell's own at the prompt (see [`crate::activity::foreground`]).
    interactive_shell: bool,
}

impl PtyProcess {
    /// Builds the [`CommandBuilder`] for `spec`, deciding *how* to hand its
    /// `command` string to the OS.
    ///
    /// Agent commands (`ProcessKind::Agent`) are always `binary arg1 arg2 …`
    /// with no shell syntax — [`crate::agent::CliAdapter::build_launch`]
    /// builds that string by shell-quoting each argument. On Unix that quoted
    /// string is handed to `$SHELL -lc` as one opaque argument and parsed
    /// once, correctly, by a real POSIX shell. On Windows the analogous
    /// `cmd.exe /C <string>` does not work: portable-pty must itself flatten
    /// our `.arg()` calls into one `CreateProcessW` command line, so passing
    /// our already-quoted string as a single argument makes portable-pty
    /// quote it *again* — but `cmd.exe`'s own `/C` parsing has no notion of
    /// the backslash-escaping that second layer relies on, so it re-splits
    /// the string on whitespace, corrupting any argument that needed
    /// quoting (e.g. truncating a prompt at the first space or quote).
    ///
    /// So on Windows, agent commands bypass `cmd.exe` entirely: the string
    /// is re-tokenized with [`crate::platform::parse_windows_argv`] (the
    /// exact inverse of the quoting `build_launch` applied) and the binary is
    /// spawned directly, one argument per `.arg()` call, so portable-pty's
    /// own quoting is the *only* layer in play. Services and terminals are
    /// unaffected — their `command` is arbitrary shell syntax from
    /// `podium.yml` or the user's chosen shell, which still needs a real
    /// shell (`cmd.exe` on Windows) to interpret.
    ///
    /// On the WSL backend (`wsl`, the project's — see
    /// [`crate::platform::wsl_for`]) there is no `cmd.exe` layer: the string
    /// goes to bash inside the distro (`wsl.exe … -e bash -lic <string>`),
    /// already POSIX-quoted by `build_launch` for that same backend, exactly
    /// like Unix — so agents take the shell path too.
    #[cfg(windows)]
    fn build_command(spec: &ProcessSpec, wsl: Option<&WslBackend>) -> CoreResult<CommandBuilder> {
        if wsl.is_none() && matches!(spec.kind, ProcessKind::Agent { .. }) {
            // Resolved to an absolute path there: portable-pty's own
            // Windows PATH search accepts the first same-named *directory*
            // it finds as readily as a real executable, which makes
            // `CreateProcessW` fail with `ERROR_ACCESS_DENIED` when a CLI's
            // own data folder (e.g. Claude Code's `%LOCALAPPDATA%\claude\`)
            // sits earlier in `PATH` than its actual binary. See
            // `platform::resolve_windows_executable`.
            let (program, args) = crate::platform::windows_command(&spec.command)?;
            crate::platform::check_batch_args(&program, &args)?;
            let mut cmd = CommandBuilder::new(program);
            cmd.args(args);
            return Ok(cmd);
        }
        Self::shell_command(spec, wsl)
    }

    #[cfg(unix)]
    fn build_command(spec: &ProcessSpec, wsl: Option<&WslBackend>) -> CoreResult<CommandBuilder> {
        Self::shell_command(spec, wsl)
    }

    /// `spec.command` through the login shell of backend `wsl`. In the WSL
    /// distro the working directory rides along as `wsl.exe --cd` (see
    /// [`crate::platform::login_shell_in`]).
    fn shell_command(spec: &ProcessSpec, wsl: Option<&WslBackend>) -> CoreResult<CommandBuilder> {
        let (shell, prefix) = crate::platform::login_shell_in(wsl, &spec.cwd)?;
        let mut cmd = CommandBuilder::new(shell);
        for arg in prefix {
            cmd.arg(arg);
        }
        cmd.arg(&spec.command);
        Ok(cmd)
    }

    /// Spawn `spec` in a new PTY on backend `wsl` — the project's, decided
    /// once when it opened ([`crate::platform::wsl_for`]), so a launch plan
    /// quoted for one shell is never run by another. On the WSL backend the
    /// caller must hold the WSL launch gate (`launch_gate`, from
    /// [`crate::platform::wsl_launch_guard_for`]) across this call and drop it
    /// only once it returns — by then the reader thread is running and can
    /// answer ConPTY's startup query. It is taken by reference, not dropped
    /// here, so the caller can take it before any lock of its own and release
    /// it (with its settle sleep) after that lock, never while holding it.
    pub fn spawn(
        spec: &ProcessSpec,
        wsl: Option<&WslBackend>,
        _launch_gate: Option<&crate::platform::WslLaunchGuard>,
        size: Option<(u16, u16)>,
        scrollback: Arc<Mutex<ScrollbackBuffer>>,
        chunk_tx: broadcast::Sender<TermChunk>,
        on_exit: ExitCallback,
    ) -> CoreResult<Self> {
        let (cols, rows) = size.unwrap_or((80, 24));
        let pair = native_pty_system()
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| CoreError::Pty(e.to_string()))?;

        let mut cmd = Self::build_command(spec, wsl)?;
        for (key, value) in &spec.env {
            cmd.env(key, value);
        }
        cmd.env("TERM", "xterm-256color");
        if wsl.is_some() {
            // The real cwd went to `wsl.exe --cd`; `wsl.exe` itself gets a
            // plain local directory (it starts in a distro-default dir when
            // handed a `\\wsl.localhost` one). And environment variables only
            // cross into WSL when listed in `WSLENV`.
            cmd.cwd(std::env::temp_dir());
            let keys = spec.env.iter().map(|(key, _)| key.as_str()).chain(["TERM"]);
            let existing = std::env::var("WSLENV").ok();
            cmd.env(
                "WSLENV",
                crate::platform::wslenv_with(existing.as_deref(), keys),
            );
        } else {
            cmd.cwd(&spec.cwd);
        }

        let mut child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| CoreError::Pty(e.to_string()))?;
        // Drop our slave handle so the reader sees EOF once the child exits.
        drop(pair.slave);

        let pid = child
            .process_id()
            .ok_or_else(|| CoreError::Pty("spawned child has no pid".to_string()))?;

        // Split off a killer handle before the child moves into the wait
        // thread; Windows stop() uses it (Unix signals the process group).
        #[cfg(windows)]
        let killer = child.clone_killer();

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| CoreError::Pty(e.to_string()))?;
        let writer = Arc::new(Mutex::new(
            pair.master
                .take_writer()
                .map_err(|e| CoreError::Pty(e.to_string()))?,
        ));
        #[cfg(windows)]
        let reply_writer = Arc::clone(&writer);

        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            #[cfg(windows)]
            let mut handshake = CursorHandshake::new();
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => {
                        // Bytes held back as a possible split query: the
                        // stream ended, so they were output after all.
                        #[cfg(windows)]
                        {
                            let rest = handshake.take_pending();
                            if !rest.is_empty() {
                                let mut sb = scrollback.lock().expect(LOCK_POISONED);
                                let seq = sb.append(&rest);
                                let _ = chunk_tx.send(TermChunk { seq, bytes: rest });
                            }
                        }
                        break;
                    }
                    Ok(n) => {
                        #[allow(unused_mut)] // only mutated on Windows
                        let mut bytes = buf[..n].to_vec();
                        #[cfg(windows)]
                        if handshake.strip(&mut bytes) {
                            let mut w = reply_writer.lock().expect(LOCK_POISONED);
                            let _ = w.write_all(CURSOR_POSITION_REPLY);
                            let _ = w.flush();
                        }
                        if bytes.is_empty() {
                            continue;
                        }
                        // Append + broadcast under one lock: seq order stays
                        // consistent for attach() snapshots.
                        let mut sb = scrollback.lock().expect(LOCK_POISONED);
                        let seq = sb.append(&bytes);
                        let _ = chunk_tx.send(TermChunk { seq, bytes });
                    }
                }
            }
        });

        std::thread::spawn(move || {
            let code = match child.wait() {
                // Signal-terminated children have no meaningful exit code.
                Ok(status) if status.signal().is_some() => None,
                Ok(status) => Some(status.exit_code() as i32),
                Err(_) => None,
            };
            on_exit(code);
        });

        Ok(Self {
            master: Mutex::new(pair.master),
            writer,
            #[cfg(windows)]
            killer: Mutex::new(killer),
            pid,
            interactive_shell: matches!(spec.kind, ProcessKind::Terminal)
                && spec.command == INTERACTIVE_SHELL_COMMAND,
        })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn is_interactive_shell(&self) -> bool {
        self.interactive_shell
    }

    /// The PTY's foreground process group (`tcgetpgrp` on the master), or
    /// `None` when the PTY is gone. One syscall under the master lock, which
    /// only `resize` shares.
    #[cfg(unix)]
    pub fn foreground_group(&self) -> Option<i32> {
        self.master
            .lock()
            .expect(LOCK_POISONED)
            .process_group_leader()
    }

    pub fn write(&self, bytes: &[u8]) -> CoreResult<()> {
        self.write_counted(bytes).map_err(|(_, e)| e.into())
    }

    /// [`Self::write`]; an error also says how many bytes went in before it.
    pub(crate) fn write_counted(&self, bytes: &[u8]) -> Result<(), (usize, std::io::Error)> {
        let mut writer = self.writer.lock().expect(LOCK_POISONED);
        let mut written = 0;
        while written < bytes.len() {
            match writer.write(&bytes[written..]) {
                Ok(0) => return Err((written, std::io::ErrorKind::WriteZero.into())),
                Ok(n) => written += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err((written, e)),
            }
        }
        writer.flush().map_err(|e| (written, e))
    }

    /// The next write fails after `takes` bytes; later ones work again.
    #[cfg(all(test, unix))]
    pub(crate) fn fail_next_write(&self, takes: usize) {
        struct Failing {
            to: Box<dyn Write + Send>,
            left: Option<usize>,
        }
        impl Write for Failing {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                match self.left {
                    Some(0) => {
                        self.left = None;
                        Err(std::io::Error::other("broken on purpose"))
                    }
                    Some(left) => {
                        let n = self.to.write(&bytes[..left.min(bytes.len())])?;
                        self.left = Some(left - n);
                        Ok(n)
                    }
                    None => self.to.write(bytes),
                }
            }
            fn flush(&mut self) -> std::io::Result<()> {
                self.to.flush()
            }
        }
        let mut writer = self.writer.lock().expect(LOCK_POISONED);
        let to = std::mem::replace(&mut *writer, Box::new(std::io::sink()));
        *writer = Box::new(Failing {
            to,
            left: Some(takes),
        });
    }

    pub fn resize(&self, cols: u16, rows: u16) -> CoreResult<()> {
        self.master
            .lock()
            .expect(LOCK_POISONED)
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| CoreError::Pty(e.to_string()))
    }

    /// Gracefully stop the process.
    ///
    /// Unix: SIGTERM the whole process group now, then SIGKILL it after a
    /// grace period if it is still alive (portable-pty spawns the child as a
    /// session leader, so pgid == pid). Must be called from within a tokio
    /// runtime — the SIGKILL escalation runs on a spawned task.
    #[cfg(unix)]
    pub fn stop(&self) {
        use nix::sys::signal::{killpg, Signal};
        use nix::unistd::Pid;

        let pgid = Pid::from_raw(self.pid as i32);
        let _ = killpg(pgid, Signal::SIGTERM);
        tokio::spawn(async move {
            tokio::time::sleep(STOP_GRACE).await;
            if killpg(pgid, None::<Signal>).is_ok() {
                let _ = killpg(pgid, Signal::SIGKILL);
            }
        });
    }

    /// Windows: terminate the ConPTY child via its killer handle. Windows has
    /// no process groups, so this is an immediate TerminateProcess; any
    /// grandchildren are reaped when the pseudoconsole tears down as the
    /// master handle drops.
    // ponytail: single-process kill. If orphaned grandchildren become a
    // problem, spawn the child into a Win32 Job Object and kill that instead.
    #[cfg(windows)]
    pub fn stop(&self) {
        let _ = self.killer.lock().expect(LOCK_POISONED).kill();
    }
}

/// ConPTY's startup cursor-position query (DSR 6).
#[cfg(any(windows, test))]
const CURSOR_POSITION_QUERY: &[u8] = b"\x1b[6n";
/// Reply for a fresh pseudoconsole: cursor at row 1, column 1.
#[cfg(windows)]
const CURSOR_POSITION_REPLY: &[u8] = b"\x1b[1;1R";
/// How far into a spawn's output the startup query may appear. Past this,
/// a query is the program's own and is left for the terminal to answer.
#[cfg(any(windows, test))]
const HANDSHAKE_WINDOW: usize = 256;

/// Answers ConPTY's startup handshake on the backend's behalf.
///
/// portable-pty opens the pseudoconsole with `PSEUDOCONSOLE_INHERIT_CURSOR`,
/// so ConPTY emits `ESC[6n` first and holds the child until it gets a
/// cursor-position reply. The frontend's xterm.js would answer, but only once
/// someone opens that terminal — until then an `auto_start` service, a
/// background agent or a supervised restart would sit blocked. So the reader
/// thread answers the first query itself and strips it from the output (so
/// xterm doesn't answer it a second time when it replays the scrollback).
/// Unix PTYs never send it.
#[cfg(any(windows, test))]
struct CursorHandshake {
    /// Bytes of the stream read so far.
    seen: usize,
    done: bool,
    /// The tail of the previous chunk, held back because it is the start of
    /// a query that may finish in the next read (`ESC` | `[6n`).
    pending: Vec<u8>,
}

#[cfg(any(windows, test))]
impl CursorHandshake {
    fn new() -> Self {
        Self {
            seen: 0,
            done: false,
            pending: Vec::new(),
        }
    }

    /// Removes the startup query from `bytes` if this chunk carries it;
    /// returns whether it did (the caller then sends the reply). While the
    /// query is still expected, a chunk ending in a partial query keeps that
    /// tail back and prepends it to the next one, so a query split across
    /// two reads is still found.
    fn strip(&mut self, bytes: &mut Vec<u8>) -> bool {
        if self.done {
            return false;
        }
        // Stream offset of the first byte of what gets searched.
        let start = self.seen - self.pending.len();
        self.seen += bytes.len();
        if !self.pending.is_empty() {
            let mut joined = std::mem::take(&mut self.pending);
            joined.extend_from_slice(bytes);
            *bytes = joined;
        }
        let window = HANDSHAKE_WINDOW.saturating_sub(start);
        let found = bytes
            .windows(CURSOR_POSITION_QUERY.len())
            .position(|w| w == CURSOR_POSITION_QUERY)
            .filter(|&at| at < window);
        if let Some(at) = found {
            bytes.drain(at..at + CURSOR_POSITION_QUERY.len());
            self.done = true;
            return true;
        }
        if start + bytes.len() >= HANDSHAKE_WINDOW {
            self.done = true;
            return false;
        }
        if let Some(k) = (1..CURSOR_POSITION_QUERY.len())
            .rev()
            .find(|&k| bytes.ends_with(&CURSOR_POSITION_QUERY[..k]))
        {
            self.pending = bytes.split_off(bytes.len() - k);
        }
        false
    }

    /// Whatever [`Self::strip`] is still holding back, for when the stream
    /// ends before the next read.
    #[cfg_attr(not(windows), allow(dead_code))]
    fn take_pending(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.pending)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_query_is_stripped_once() {
        let mut hs = CursorHandshake::new();
        let mut first = b"\x1b[?9001h\x1b[6n".to_vec();
        assert!(hs.strip(&mut first));
        assert_eq!(first, b"\x1b[?9001h");

        // A later query is the program's own: left for the terminal.
        let mut later = b"\x1b[6n".to_vec();
        assert!(!hs.strip(&mut later));
        assert_eq!(later, b"\x1b[6n");
    }

    #[test]
    fn query_in_a_later_chunk_within_the_window_is_stripped() {
        let mut hs = CursorHandshake::new();
        let mut init = b"\x1b[?25l".to_vec();
        assert!(!hs.strip(&mut init));
        let mut chunk = b"\x1b[6n\x1b[?25h".to_vec();
        assert!(hs.strip(&mut chunk));
        assert_eq!(chunk, b"\x1b[?25h");
    }

    #[test]
    fn query_split_across_two_reads_is_stripped() {
        let mut hs = CursorHandshake::new();
        let mut first = b"\x1b[?25l\x1b".to_vec();
        assert!(!hs.strip(&mut first));
        assert_eq!(first, b"\x1b[?25l", "the partial query is held back");
        let mut second = b"[6nhello".to_vec();
        assert!(hs.strip(&mut second));
        assert_eq!(second, b"hello");
    }

    #[test]
    fn held_back_bytes_that_are_not_a_query_come_through() {
        let mut hs = CursorHandshake::new();
        let mut first = b"a\x1b[".to_vec();
        assert!(!hs.strip(&mut first));
        assert_eq!(first, b"a");
        let mut second = b"31mred".to_vec();
        assert!(!hs.strip(&mut second));
        assert_eq!(second, b"\x1b[31mred");
    }

    #[test]
    fn held_back_bytes_are_returned_when_the_stream_ends() {
        let mut hs = CursorHandshake::new();
        let mut last = b"bye\x1b[6".to_vec();
        assert!(!hs.strip(&mut last));
        assert_eq!(last, b"bye");
        assert_eq!(hs.take_pending(), b"\x1b[6");
    }

    #[test]
    fn query_past_the_window_is_left_alone() {
        let mut hs = CursorHandshake::new();
        let mut output = vec![b'x'; HANDSHAKE_WINDOW];
        assert!(!hs.strip(&mut output));
        let mut query = CURSOR_POSITION_QUERY.to_vec();
        assert!(!hs.strip(&mut query));
        assert_eq!(query, CURSOR_POSITION_QUERY);
    }
}
