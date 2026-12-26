//! Bounded ring buffer of raw terminal output (ANSI bytes included).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::activity::ReportedState;

/// Default byte cap: 2 MiB of raw output per process.
pub const DEFAULT_CAP_BYTES: usize = 2 * 1024 * 1024;

/// Two chunks further apart than this belong to different bursts of output.
/// A working agent's spinner repaints every ~100 ms, so it never leaves a
/// gap this long; a lone redraw (after a resize, drawing a prompt) does.
pub const BURST_GAP: Duration = Duration::from_secs(1);

/// Output this soon after a keystroke or resize is the terminal answering it
/// (an echo, a repaint), not work. Claude Code answers within 8 to 33 ms.
pub const ECHO_WINDOW: Duration = Duration::from_millis(100);

/// A burst this long is work in progress, and output inside it is never
/// taken for an echo: key repeat, wheel scrolling or a drag-resize would
/// otherwise hide a working process. Mirrors the frontend's `MIN_BURST_MS`.
pub const SUSTAINED_BURST: Duration = Duration::from_millis(300);

/// How much of the output already looked at [`ScrollbackBuffer::menu_open`]
/// looks at again: a sign of a menu may be split over two chunks.
const MENU_OVERLAP: usize = 1024;

/// How recently, and for how long, a process has been printing. Backs the
/// UI's "working…" indicator: a lone redraw is one short burst, sustained
/// output (a spinner, streamed text) is a burst that keeps growing. Ages
/// rather than timestamps, so the frontend has no clock to align.
///
/// The scrollback fills the output timing; the rest is what the process
/// itself reported ([`crate::activity`]), which wins over the timing guess.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputActivity {
    /// Milliseconds since the last chunk of output that was not an echo
    /// (see [`ECHO_WINDOW`]).
    pub quiet_ms: u64,
    /// Milliseconds the latest burst lasted: from its first chunk (the first
    /// after a gap of at least [`BURST_GAP`]) to its last.
    pub burst_ms: u64,
    /// What the process reports it is doing; `None` when it reports nothing.
    pub state: Option<ReportedState>,
    /// What a waiting process is waiting for, when it says.
    pub waiting_for: Option<String>,
    /// Milliseconds spent in `state`; `None` exactly when `state` is.
    pub state_ms: Option<u64>,
    /// Sub-agents and background shells an agent has running.
    pub subagents: u32,
    pub shells: u32,
}

/// Ring buffer of output chunks with a monotonically increasing sequence
/// number per appended chunk. Oldest chunks are evicted once the byte cap
/// is exceeded; the sequence keeps counting regardless.
#[derive(Debug)]
pub struct ScrollbackBuffer {
    chunks: VecDeque<Vec<u8>>,
    total_bytes: usize,
    cap_bytes: usize,
    next_seq: u64,
    /// When the last chunk arrived; `None` before any output. Drives the
    /// assistant's "this agent may be waiting on input" detection.
    last_append_at: Option<Instant>,
    /// When the last chunk that counts for activity (not an echo) arrived.
    counted_at: Option<Instant>,
    /// First chunk of the burst `counted_at` belongs to.
    burst_started_at: Option<Instant>,
    /// When the user last typed or resized the terminal.
    stimulus_at: Option<Instant>,
    /// What [`Self::menu_open`] last found, up to which chunk, and the end of
    /// what it looked at.
    menu: Option<Instant>,
    menu_seq: u64,
    menu_tail: Vec<u8>,
}

impl ScrollbackBuffer {
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_CAP_BYTES)
    }

    pub fn with_capacity(cap_bytes: usize) -> Self {
        Self {
            chunks: VecDeque::new(),
            total_bytes: 0,
            cap_bytes,
            next_seq: 0,
            last_append_at: None,
            counted_at: None,
            burst_started_at: None,
            stimulus_at: None,
            menu: None,
            menu_seq: 0,
            menu_tail: Vec::new(),
        }
    }

    /// Append a chunk and return the sequence number assigned to it.
    pub fn append(&mut self, bytes: &[u8]) -> u64 {
        self.append_at(bytes, Instant::now())
    }

    /// The user typed into or resized the terminal: output in the next
    /// [`ECHO_WINDOW`] answers that and does not count as activity.
    pub fn note_stimulus(&mut self) {
        self.note_stimulus_at(Instant::now());
    }

    /// [`Self::note_stimulus`] with an explicit clock.
    fn note_stimulus_at(&mut self, now: Instant) {
        self.stimulus_at = Some(now);
    }

    /// [`Self::append`] with an explicit clock, so burst timing is testable.
    fn append_at(&mut self, bytes: &[u8], now: Instant) -> u64 {
        let sustained = self
            .counted_at
            .zip(self.burst_started_at)
            .is_some_and(|(last, start)| {
                now.saturating_duration_since(last) <= BURST_GAP
                    && last.saturating_duration_since(start) >= SUSTAINED_BURST
            });
        let echo = !sustained
            && self
                .stimulus_at
                .is_some_and(|at| now.saturating_duration_since(at) <= ECHO_WINDOW);
        if !echo {
            if self
                .counted_at
                .is_none_or(|last| now.duration_since(last) > BURST_GAP)
            {
                self.burst_started_at = Some(now);
            }
            self.counted_at = Some(now);
        }
        self.last_append_at = Some(now);
        let seq = self.next_seq;
        self.next_seq += 1;
        self.total_bytes += bytes.len();
        self.chunks.push_back(bytes.to_vec());
        // Evict oldest chunks over the cap, but always retain the newest
        // chunk even if it alone exceeds the cap.
        while self.total_bytes > self.cap_bytes && self.chunks.len() > 1 {
            if let Some(front) = self.chunks.pop_front() {
                self.total_bytes -= front.len();
            }
        }
        seq
    }

    /// Contiguous copy of everything retained, plus the next expected seq.
    pub fn snapshot(&self) -> (Vec<u8>, u64) {
        let mut out = Vec::with_capacity(self.total_bytes);
        for chunk in &self.chunks {
            out.extend_from_slice(chunk);
        }
        (out, self.next_seq)
    }

    /// The sequence number the next chunk gets.
    pub fn next_seq(&self) -> u64 {
        self.next_seq
    }

    /// What arrived from sequence number `seq` on, as far as it is retained.
    pub fn since(&self, seq: u64) -> Vec<u8> {
        let first = self.next_seq - self.chunks.len() as u64;
        let old = usize::try_from(seq.saturating_sub(first)).unwrap_or(usize::MAX);
        self.chunks.iter().skip(old).flatten().copied().collect()
    }

    /// Whether the output leaves an agent's CLI with a menu open. Looks only
    /// at what arrived since the last call and remembers the answer: a menu
    /// can stay open for hours while a spinner beside it fills the buffer.
    // shortcut: reads the signs out of the output instead of drawing the
    // screen; use a terminal emulator when a CLI has no sign to go by.
    pub(crate) fn menu_open(&mut self, claude: bool) -> bool {
        if self.menu_seq < self.next_seq {
            let mut output = std::mem::take(&mut self.menu_tail);
            output.extend(self.since(self.menu_seq));
            self.menu_seq = self.next_seq;
            let text = strip_ansi_escapes::strip(&output);
            let text = String::from_utf8_lossy(&text);
            if let Some(open) = crate::subagent::menu_open_after(&text, claude) {
                self.menu = open.then(|| self.menu.unwrap_or_else(Instant::now));
            }
            self.menu_tail = output.split_off(output.len().saturating_sub(MENU_OVERLAP));
        }
        self.menu.is_some()
    }

    /// Since when the menu is open that [`Self::menu_open`] last found.
    pub(crate) fn menu_since(&self) -> Option<Instant> {
        self.menu
    }

    /// Whatever menu there was is gone: a new run, or a key that closed it.
    pub(crate) fn menu_closed(&mut self) {
        self.menu = None;
        self.menu_seq = self.next_seq;
        self.menu_tail.clear();
    }

    /// When output last arrived, or `None` while the process has been silent
    /// since it started.
    pub fn last_append_at(&self) -> Option<Instant> {
        self.last_append_at
    }

    /// Output timing as of `now`, or `None` while nothing but echoes was
    /// ever printed.
    pub fn output_activity(&self, now: Instant) -> Option<OutputActivity> {
        let last = self.counted_at?;
        let start = self.burst_started_at.unwrap_or(last);
        let ms = |d: Duration| u64::try_from(d.as_millis()).unwrap_or(u64::MAX);
        Some(OutputActivity {
            quiet_ms: ms(now.saturating_duration_since(last)),
            burst_ms: ms(last.saturating_duration_since(start)),
            ..OutputActivity::default()
        })
    }

    /// The last `max` bytes of retained output.
    pub fn tail_bytes(&self, max: usize) -> Vec<u8> {
        let (all, _) = self.snapshot();
        if all.len() <= max {
            all
        } else {
            all[all.len() - max..].to_vec()
        }
    }
}

impl Default for ScrollbackBuffer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How Claude Code 2.1.358 draws (recorded, shortened): a turn at work,
    /// its permission prompt, a move through that prompt, and the answer.
    const AT_WORK: &str = "\x1b[24H  \x1b[5Gmanual mode on\x1b[24;22Hesc to interrupt · \
        \x1b[41G← \x1b[43Gfor agents\x1b[m\x1b[22;3H";
    const PROMPT: &str = "\x1b[B \x1b[1mBash command\x1b[m\x1b[K\r\x1b[B \x1b[mmkfifo demo\r\x1b[B \
        \x1b[mDo you want to proceed?\r\x1b[B \x1b[38;5;63m❯ \x1b[4G\x1b[38;5;240m1. \x1b[38;5;63mYes\r\
        \x1b[B   \x1b[38;5;240m2. \x1b[mYes, and don’t \x1b[22Gask again for: mkfifo demo *\r\x1b[B   \
        \x1b[38;5;240m3. \x1b[mNo\r\x1b[B\x1b[K\x1b[B \x1b[38;5;240mtab to amend · \x1b[17Gctrl+x r to \
        report unwanted prompt · \x1b[54Gesc to cancel\x1b[m\x1b[17;2H";
    const BLINK: &str = "\x1b[7H \x1b[10B\x1b[7H\x1b[38;5;240m⏺\x1b[m\x1b[17;2H";
    const MOVED: &str = "\x1b[17H  \x1b[7GYes\r\x1b[B \x1b[38;5;63m❯\x1b[7GYes, and don’t";
    const ANSWERED: &str = "\x1b[22H❯ \x1b[m\x1b[K\r\x1b[B  \x1b[38;5;129m⏵⏵ accept edits on \
        \x1b[38;5;240m(shift+tab to cycle) · esc to interrupt\x1b[m\x1b[K\x1b[22;3H\x1b[?25h";
    /// The end of a turn that asks something in the answer itself, with the
    /// footer that then stays as it was.
    const ASKED: &str =
        "\x1b[10H⏺ \x1b[3GDo you want to continue with step two?\x1b[22H❯ \x1b[24;42H\x1b[K";

    #[test]
    fn a_claude_menu_is_open_from_its_prompt_to_the_footer_after_it() {
        // However the output is cut into chunks.
        for size in [1, 7, 64, 4096] {
            let mut buf = ScrollbackBuffer::with_capacity(2048);
            let mut print = |text: &str| {
                for chunk in text.as_bytes().chunks(size) {
                    buf.append(chunk);
                    buf.menu_open(true);
                }
                buf.menu_open(true)
            };
            assert!(!print(AT_WORK));
            assert!(print(PROMPT), "{size}");
            assert!(print(&BLINK.repeat(200)), "the prompt left the buffer");
            assert!(print(MOVED), "{size}");
            assert!(!print(ANSWERED), "{size}");
            assert!(!print(ASKED), "{size}");
            assert!(print(PROMPT), "{size}");
        }
    }

    #[test]
    fn a_plan_and_the_trust_dialog_are_menus_too() {
        for prompt in [
            "Would you like to proceed?\r\n\r\n❯ 1. Yes, and use auto mode\r\n  2. No\r\n",
            "Trust this folder?\r\n❯ No, exit\r\nenter to confirm · \x1b[21Gesc to cancel",
        ] {
            let mut buf = ScrollbackBuffer::new();
            buf.append(prompt.as_bytes());
            assert!(buf.menu_open(true), "{prompt}");
            buf.menu_closed();
            assert!(!buf.menu_open(true), "{prompt}");
        }
    }

    #[test]
    fn seq_is_monotonic_per_chunk() {
        let mut buf = ScrollbackBuffer::new();
        assert_eq!(buf.append(b"a"), 0);
        assert_eq!(buf.append(b"bb"), 1);
        assert_eq!(buf.append(b""), 2);
        let (_, next) = buf.snapshot();
        assert_eq!(next, 3);
    }

    #[test]
    fn snapshot_returns_contiguous_bytes() {
        let mut buf = ScrollbackBuffer::new();
        buf.append(b"hello ");
        buf.append(b"world");
        let (bytes, next) = buf.snapshot();
        assert_eq!(bytes, b"hello world");
        assert_eq!(next, 2);
    }

    #[test]
    fn evicts_oldest_chunks_over_cap() {
        let mut buf = ScrollbackBuffer::with_capacity(10);
        buf.append(b"aaaa"); // 4 bytes
        buf.append(b"bbbb"); // 8 bytes
        buf.append(b"cccc"); // 12 -> evict "aaaa"
        let (bytes, next) = buf.snapshot();
        assert_eq!(bytes, b"bbbbcccc");
        assert_eq!(next, 3);

        buf.append(b"dddddddddd"); // 10-byte chunk evicts everything else
        let (bytes, next) = buf.snapshot();
        assert_eq!(bytes, b"dddddddddd");
        assert_eq!(next, 4);
    }

    #[test]
    fn oversized_single_chunk_is_retained() {
        let mut buf = ScrollbackBuffer::with_capacity(4);
        buf.append(b"toolongchunk");
        let (bytes, _) = buf.snapshot();
        assert_eq!(bytes, b"toolongchunk");
    }

    #[test]
    fn output_activity_tracks_quiet_time_and_burst_length() {
        let t0 = Instant::now();
        let mut buf = ScrollbackBuffer::new();
        assert_eq!(buf.output_activity(t0), None);

        // A spinner repainting every 100 ms is one growing burst.
        buf.append_at(b"a", t0);
        buf.append_at(b"b", t0 + Duration::from_millis(100));
        buf.append_at(b"c", t0 + Duration::from_millis(200));
        let a = buf
            .output_activity(t0 + Duration::from_millis(250))
            .unwrap();
        assert_eq!(
            a,
            OutputActivity {
                quiet_ms: 50,
                burst_ms: 200,
                ..OutputActivity::default()
            }
        );

        // A lone redraw after a silence longer than the gap is a fresh burst
        // of zero length — a resize repaint must not read as work.
        buf.append_at(b"d", t0 + Duration::from_secs(5));
        let a = buf
            .output_activity(t0 + Duration::from_millis(5010))
            .unwrap();
        assert_eq!(
            a,
            OutputActivity {
                quiet_ms: 10,
                burst_ms: 0,
                ..OutputActivity::default()
            }
        );
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn echoes_of_typing_never_read_as_working() {
        let t0 = Instant::now();
        let mut buf = ScrollbackBuffer::new();
        buf.append_at(b"prompt", t0);
        // Five keys 250 ms apart, each echoed 12 ms later.
        for i in 1..=5 {
            let key = t0 + ms(2000 + i * 250);
            buf.note_stimulus_at(key);
            buf.append_at(b"k", key + ms(12));
            let a = buf.output_activity(key + ms(12)).unwrap();
            assert_eq!(a.burst_ms, 0, "key {i}");
            assert_eq!(a.quiet_ms, 2000 + i * 250 + 12, "key {i}");
        }
        // The echoes still count as output for the input-prompt checks.
        assert_eq!(buf.last_append_at(), Some(t0 + ms(2000 + 5 * 250 + 12)));
    }

    #[test]
    fn the_echo_window_ends_after_100_ms() {
        let t0 = Instant::now();
        let mut buf = ScrollbackBuffer::new();
        buf.note_stimulus_at(t0);
        buf.append_at(b"a", t0 + ms(100));
        assert_eq!(
            buf.output_activity(t0 + ms(100)),
            None,
            "+100 ms is an echo"
        );
        buf.append_at(b"b", t0 + ms(101));
        assert_eq!(buf.output_activity(t0 + ms(101)).unwrap().quiet_ms, 0);
    }

    #[test]
    fn work_after_a_keystroke_still_counts() {
        let t0 = Instant::now();
        let mut buf = ScrollbackBuffer::new();
        buf.note_stimulus_at(t0);
        for i in 0..=10 {
            buf.append_at(b".", t0 + ms(i * 100));
        }
        let a = buf.output_activity(t0 + ms(1000)).unwrap();
        assert!(a.burst_ms >= 300, "{a:?}");
    }

    #[test]
    fn continuous_input_does_not_hide_a_sustained_burst() {
        let t0 = Instant::now();
        let mut buf = ScrollbackBuffer::new();
        // A chunk every 100 ms; from 400 ms on (burst sustained), a stimulus
        // every 30 ms (key repeat, wheel, drag-resize). Every chunk counts.
        for tick in 0..=300 {
            let elapsed = tick * 10;
            let now = t0 + ms(elapsed);
            if elapsed >= 400 && elapsed % 30 == 0 {
                buf.note_stimulus_at(now);
            }
            if elapsed % 100 == 0 {
                buf.append_at(b".", now);
                assert_eq!(buf.output_activity(now).unwrap().burst_ms, elapsed);
            }
        }
    }

    #[test]
    fn continuous_echoes_on_an_idle_process_never_build_a_burst() {
        let t0 = Instant::now();
        let mut buf = ScrollbackBuffer::new();
        buf.append_at(b"prompt", t0);
        // A stimulus every 30 ms for 3 s, each echoed 12 ms later.
        for i in 0..100 {
            let key = t0 + ms(2000 + i * 30);
            buf.note_stimulus_at(key);
            buf.append_at(b"k", key + ms(12));
            assert_eq!(buf.output_activity(key + ms(12)).unwrap().burst_ms, 0);
        }
    }

    #[test]
    fn output_between_keys_typed_every_250_ms_still_builds_a_burst() {
        let t0 = Instant::now();
        let mut buf = ScrollbackBuffer::new();
        let mut last_burst = 0;
        // A chunk every 100 ms for 3 s, a key every 250 ms, on a 50 ms tick.
        for tick in 0..=60 {
            let elapsed = tick * 50;
            let now = t0 + ms(elapsed);
            if elapsed % 250 == 0 {
                buf.note_stimulus_at(now);
            }
            if elapsed % 100 == 0 {
                buf.append_at(b".", now);
            }
            if let Some(a) = buf.output_activity(now) {
                assert!(a.burst_ms >= last_burst, "{elapsed} ms: {a:?}");
                last_burst = a.burst_ms;
            }
        }
        assert!(last_burst >= 2500, "{last_burst}");
    }

    #[test]
    fn tail_bytes_returns_suffix() {
        let mut buf = ScrollbackBuffer::new();
        buf.append(b"0123456789");
        assert_eq!(buf.tail_bytes(4), b"6789");
        assert_eq!(buf.tail_bytes(100), b"0123456789");
    }
}
