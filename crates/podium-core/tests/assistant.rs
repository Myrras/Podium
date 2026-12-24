//! Integration tests for the personal-assistant session, driven by a fake
//! `claude` binary: a script that speaks the same `stream-json` protocol as
//! the real CLI, so the whole spawn → send → parse → event path runs for real
//! without needing Claude Code installed.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use podium_core::assistant::{
    AssistantEvent, AssistantPolling, SweepScope, SweepScopeEntry, TranscriptRole,
};
use podium_core::{
    AdapterRegistry, AgentAdapter, AgentLaunchCtx, AssistantConfig, Attachment, AutonomyMode,
    CoreError, CoreResult, ExternalReplyStatus, LaunchPlan, McpConnectInfo, Orchestrator,
    PendingId, PodiumEvent, ProactivityConfig, ProcessId, ProcessKind, ProcessSpec, ProcessStatus,
    ResponseItem, ResponseKind, ResponseReason, RestartPolicy, SubagentConfig, SubagentKind,
    SweepConfig,
};
use tokio::sync::broadcast::Receiver;
use tokio::time::timeout;

const TEST_TIMEOUT: Duration = Duration::from_secs(30);

/// A fake CLI: greets with an init line, then answers every stdin turn with
/// one prose block, one tool call and a success result.
const FAKE_CLAUDE: &str = r#"#!/bin/sh
echo '{"type":"system","subtype":"init","session_id":"fake-session"}'
while IFS= read -r _line; do
  echo '{"type":"assistant","message":{"content":[{"type":"text","text":"hi there"},{"type":"tool_use","name":"list_todos"}]}}'
  echo '{"type":"result","subtype":"success","is_error":false,"result":"hi there"}'
done
"#;

/// A fake CLI that always answers with the bare sentinel — what the assistant
/// says when a sweep found nothing the user has to act on.
const SILENT_CLAUDE: &str = r#"#!/bin/sh
echo '{"type":"system","subtype":"init","session_id":"fake-session"}'
while IFS= read -r _line; do
  echo '{"type":"assistant","message":{"content":[{"type":"text","text":"NOTHING_TO_REPORT"}]}}'
  echo '{"type":"result","subtype":"success","is_error":false,"result":"ok"}'
done
"#;

/// A fake CLI whose answer *mentions* the sentinel while still reporting
/// something real — that must reach the user untouched.
const MENTIONS_SENTINEL_CLAUDE: &str = r#"#!/bin/sh
echo '{"type":"system","subtype":"init","session_id":"fake-session"}'
while IFS= read -r _line; do
  echo '{"type":"assistant","message":{"content":[{"type":"text","text":"Not NOTHING_TO_REPORT: a deploy is waiting on you."}]}}'
  echo '{"type":"result","subtype":"success","is_error":false,"result":"ok"}'
done
"#;

/// A fake CLI that dies immediately — stands in for "claude is not installed".
const DYING_CLAUDE: &str = "#!/bin/sh\nexit 1\n";

/// A fake CLI that records the arguments Podium launched it with, so the
/// spawn flags can be asserted without a real Claude Code. Written to a temp
/// file and renamed into place: `recorded_argv` reads `argv.txt` as soon as
/// it exists, and a direct write could be caught half-way.
const ARGV_RECORDING_CLAUDE: &str = r#"#!/bin/sh
dir="$(dirname "$0")"
printf '%s\n' "$@" > "$dir/argv.txt.tmp"
mv "$dir/argv.txt.tmp" "$dir/argv.txt"
sleep 5
"#;

/// A fake CLI that appends the `--disallowedTools` value it was launched
/// with to `disallowed.txt` and its `--resume` id (`-` when none) to
/// `resumed.txt` — one line per spawn — then echoes each turn back
/// (`echo:<text>`), taking a second over any turn whose text starts with
/// "slow". For asserting when an autonomy change replaces the session.
const SPAWN_RECORDING_CLAUDE: &str = r#"#!/bin/sh
prev=
resume=-
for a in "$@"; do
  if [ "$prev" = "--disallowedTools" ]; then
    printf '%s\n' "$a" >> "$(dirname "$0")/disallowed.txt"
  fi
  if [ "$prev" = "--resume" ]; then resume=$a; fi
  prev=$a
done
printf '%s\n' "$resume" >> "$(dirname "$0")/resumed.txt"
echo '{"type":"system","subtype":"init","session_id":"fake-session"}'
while IFS= read -r line; do
  text=$(printf '%s' "$line" | sed -n 's/.*"text":"\([^"]*\)".*/\1/p')
  case "$text" in slow*) sleep 1 ;; esac
  printf '{"type":"assistant","message":{"content":[{"type":"text","text":"echo:%s"}]}}\n' "$text"
  echo '{"type":"result","subtype":"success","is_error":false,"result":"ok"}'
done
"#;

/// A fake CLI that echoes each turn's own text back as its prose reply
/// (`echo:<text>`), so a test can tell *which* message produced *which*
/// turn — `FAKE_CLAUDE`'s canned reply cannot distinguish that.
const ECHOING_CLAUDE: &str = r#"#!/bin/sh
echo '{"type":"system","subtype":"init","session_id":"fake-session"}'
while IFS= read -r line; do
  text=$(printf '%s' "$line" | sed -n 's/.*"text":"\([^"]*\)".*/\1/p')
  printf '{"type":"assistant","message":{"content":[{"type":"text","text":"echo:%s"}]}}\n' "$text"
  echo '{"type":"result","subtype":"success","is_error":false,"result":"ok"}'
done
"#;

/// A fake CLI whose first turn fails, and every turn after that succeeds —
/// for asserting that an error still advances the queue.
const ERRORS_ONCE_THEN_OK_CLAUDE: &str = r#"#!/bin/sh
echo '{"type":"system","subtype":"init","session_id":"fake-session"}'
first=1
while IFS= read -r _line; do
  if [ "$first" = "1" ]; then
    echo '{"type":"result","subtype":"error_max_turns","is_error":true}'
    first=0
  else
    echo '{"type":"assistant","message":{"content":[{"type":"text","text":"recovered"}]}}'
    echo '{"type":"result","subtype":"success","is_error":false,"result":"ok"}'
  fi
done
"#;

/// A fake CLI that hangs forever on a turn whose text starts with "hang",
/// and echoes back anything else — for driving `assistant_interrupt`.
const HANGING_CLAUDE: &str = r#"#!/bin/sh
echo '{"type":"system","subtype":"init","session_id":"fake-session"}'
while IFS= read -r line; do
  text=$(printf '%s' "$line" | sed -n 's/.*"text":"\([^"]*\)".*/\1/p')
  case "$text" in
    hang*) sleep 30 ;;
    *)
      printf '{"type":"assistant","message":{"content":[{"type":"text","text":"echo:%s"}]}}\n' "$text"
      echo '{"type":"result","subtype":"success","is_error":false,"result":"ok"}'
      ;;
  esac
done
"#;

/// A fake CLI that reads exactly one turn, then dies without ever answering
/// it — a crash mid-turn, for asserting a queued message is reported as
/// undelivered rather than silently dropped.
const DIES_MID_TURN_CLAUDE: &str = r#"#!/bin/sh
echo '{"type":"system","subtype":"init","session_id":"fake-session"}'
read -r _line
exit 1
"#;

/// A fake CLI that appends every turn's raw stdin line to `stdin.jsonl` next
/// to it, so a test can inspect exactly what content blocks a turn carried —
/// for asserting an attachment reaches the child's stdin intact. Each append
/// is a copy renamed into place, so `recorded_stdin` never reads half a line.
const RECORDS_STDIN_CLAUDE: &str = r#"#!/bin/sh
echo '{"type":"system","subtype":"init","session_id":"fake-session"}'
dir="$(dirname "$0")"
while IFS= read -r line; do
  { cat "$dir/stdin.jsonl" 2>/dev/null; printf '%s\n' "$line"; } > "$dir/stdin.jsonl.tmp"
  mv "$dir/stdin.jsonl.tmp" "$dir/stdin.jsonl"
  echo '{"type":"assistant","message":{"content":[{"type":"text","text":"ok"}]}}'
  echo '{"type":"result","subtype":"success","is_error":false,"result":"ok"}'
done
"#;

/// A fake CLI that plays both sessions, told apart by `--model haiku`: as the
/// external sweep it records its argv (`sweep-argv.txt`), its `--resume` id
/// per spawn (`sweep-spawns.txt`, `-` when none) and every turn
/// (`sweep-stdin.jsonl`), then runs `sweep_turn` — shell code that sees the
/// turn number in `$n` — to answer; as the assistant it records
/// every turn in `stdin.jsonl` and answers `ok`. Files are replaced through a
/// temp file so a reader never sees half a line.
fn sweep_fake(sweep_turn: &str) -> String {
    sweep_fake_with("", sweep_turn)
}

/// As [`sweep_fake`], with `sweep_start` (shell) run right after the spawn is
/// recorded and before the init line, to play a CLI that never comes up.
fn sweep_fake_with(sweep_start: &str, sweep_turn: &str) -> String {
    format!(
        r#"#!/bin/sh
dir="$(dirname "$0")"
record() {{ {{ cat "$dir/$1" 2>/dev/null; printf '%s\n' "$2"; }} > "$dir/$1.tmp"; mv "$dir/$1.tmp" "$dir/$1"; }}
case " $* " in
  *" --model haiku "*)
    printf '%s\n' "$@" > "$dir/sweep-argv.txt.tmp"; mv "$dir/sweep-argv.txt.tmp" "$dir/sweep-argv.txt"
    resume=-; prev=
    for a in "$@"; do
      if [ "$prev" = "--resume" ]; then resume=$a; fi
      prev=$a
    done
    record sweep-spawns.txt "$resume"
    {sweep_start}
    echo '{{"type":"system","subtype":"init","session_id":"sweep-session"}}'
    n=0
    while IFS= read -r line; do
      n=$((n + 1))
      record sweep-stdin.jsonl "$line"
      {sweep_turn}
    done
    ;;
  *)
    echo '{{"type":"system","subtype":"init","session_id":"fake-session"}}'
    while IFS= read -r line; do
      record stdin.jsonl "$line"
      echo '{{"type":"assistant","message":{{"content":[{{"type":"text","text":"ok"}}]}}}}'
      echo '{{"type":"result","subtype":"success","is_error":false,"result":"ok"}}'
    done
    ;;
esac
"#
    )
}

/// Shell for `sweep_fake`: answer one turn with `text` (no quotes inside).
fn sweep_says(text: &str) -> String {
    format!(
        r#"printf '%s\n' '{{"type":"assistant","message":{{"content":[{{"type":"text","text":"{text}"}}]}}}}'
      printf '%s\n' '{{"type":"result","subtype":"success","is_error":false,"result":"{text}"}}'"#
    )
}

/// The lines of a file the fake CLI records, once it has at least `at_least`.
async fn recorded_lines(dir: &Path, file: &str, at_least: usize) -> Vec<String> {
    timeout(TEST_TIMEOUT, async {
        loop {
            if let Ok(raw) = std::fs::read_to_string(dir.join(file)) {
                let lines: Vec<String> = raw.lines().map(str::to_string).collect();
                if lines.len() >= at_least {
                    return lines;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{file} reaches {at_least} lines"))
}

/// A recorded stream-json turn's text block.
fn turn_text(line: &str) -> String {
    let value: serde_json::Value = serde_json::from_str(line).expect("json turn");
    value
        .pointer("/message/content/0/text")
        .and_then(|t| t.as_str())
        .expect("text block")
        .to_string()
}

/// A list entry as typed in Settings.
fn listed(id: &str) -> Vec<SweepScopeEntry> {
    vec![SweepScopeEntry {
        id: id.into(),
        label: None,
        enabled: true,
    }]
}

/// One Slack person listed, swept every 10ms.
fn slack_every_tick(orch: &Orchestrator) {
    orch.set_assistant_polling(AssistantPolling {
        interval_minutes: 1,
        scope: SweepScope {
            slack_people: listed("Ada"),
            ..Default::default()
        },
    })
    .expect("set polling");
}

fn write_fake(dir: &Path, script: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("fake-claude");
    std::fs::write(&path, script).expect("write fake cli");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    path
}

/// An orchestrator whose assistant runs `script` and persists its
/// conversation in `dir` — the same dir twice stands in for an app restart.
fn setup_in(dir: &Path, script: &str) -> Orchestrator {
    let orch = Orchestrator::new();
    orch.configure_assistant(AssistantConfig {
        command: write_fake(dir, script).to_string_lossy().into_owned(),
        cwd: Some(dir.to_path_buf()),
        data_dir: Some(dir.to_path_buf()),
    });
    orch
}

fn setup(script: &str) -> (Orchestrator, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = setup_in(dir.path(), script);
    (orch, dir)
}

/// The arguments the fake CLI was launched with (it records them on spawn).
async fn recorded_argv(dir: &Path) -> Vec<String> {
    timeout(TEST_TIMEOUT, async {
        loop {
            if let Ok(argv) = std::fs::read_to_string(dir.join("argv.txt")) {
                return argv.lines().map(str::to_string).collect();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("fake cli records its argv")
}

/// The value that follows `flag` in `args`, if the flag was passed.
fn arg_after(args: &[String], flag: &str) -> Option<String> {
    let at = args.iter().position(|a| a == flag)?;
    args.get(at + 1).cloned()
}

/// The raw `stdin.jsonl` lines `RECORDS_STDIN_CLAUDE` captured, one per turn —
/// waits until at least `at_least` lines have landed.
async fn recorded_stdin(dir: &Path, at_least: usize) -> Vec<serde_json::Value> {
    timeout(TEST_TIMEOUT, async {
        loop {
            if let Ok(raw) = std::fs::read_to_string(dir.join("stdin.jsonl")) {
                let lines: Vec<serde_json::Value> = raw
                    .lines()
                    .map(|l| serde_json::from_str(l).expect("valid json line"))
                    .collect();
                if lines.len() >= at_least {
                    return lines;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("fake cli records stdin")
}

/// Watcher timings a test can wait on: a tick in milliseconds.
fn fast_proactivity() -> ProactivityConfig {
    ProactivityConfig {
        tick: Duration::from_millis(20),
        // Real minutes, so the default 10-minute external sweep never fires
        // during a millisecond test. The poll tests shrink this themselves.
        poll_unit: Duration::from_secs(60),
    }
}

/// Watcher timings whose external sweep fires almost at once: one "minute" of
/// `poll_interval_minutes` is 10ms here.
fn fast_polling() -> ProactivityConfig {
    ProactivityConfig {
        poll_unit: Duration::from_millis(10),
        ..fast_proactivity()
    }
}

/// An agent process running `command`, so its exit can be observed.
fn agent_spec(command: &str, cwd: &Path) -> ProcessSpec {
    ProcessSpec {
        name: "fix-login".to_string(),
        command: command.to_string(),
        cwd: cwd.to_path_buf(),
        env: Vec::new(),
        kind: ProcessKind::Agent {
            adapter: "claude-code".to_string(),
        },
        restart_policy: RestartPolicy::Never,
        color: None,
    }
}

/// The text of the first `notice` event, i.e. what Podium said unprompted.
async fn next_notice(rx: &mut Receiver<PodiumEvent>) -> String {
    let events = collect_until(rx, |e| matches!(e, AssistantEvent::Notice { .. })).await;
    match events.last() {
        Some(AssistantEvent::Notice { text }) => text.clone(),
        other => panic!("expected a notice, got {other:?}"),
    }
}

/// Collect assistant events until `stop` matches (or the test times out).
async fn collect_until(
    rx: &mut Receiver<PodiumEvent>,
    stop: impl Fn(&AssistantEvent) -> bool,
) -> Vec<AssistantEvent> {
    timeout(TEST_TIMEOUT, async {
        let mut seen = Vec::new();
        while let Ok(event) = rx.recv().await {
            if let PodiumEvent::AssistantEvent { event } = event {
                let done = stop(&event);
                seen.push(event);
                if done {
                    return seen;
                }
            }
        }
        seen
    })
    .await
    .expect("assistant events within timeout")
}

#[tokio::test]
async fn a_chat_turn_streams_prose_tool_calls_and_a_turn_end() {
    let (orch, _dir) = setup(FAKE_CLAUDE);
    let mut rx = orch.subscribe_events();

    orch.assistant_send("hello").await.expect("send");
    let events = collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;

    assert_eq!(
        events,
        vec![
            AssistantEvent::Started {
                session_id: "fake-session".to_string()
            },
            AssistantEvent::Message {
                text: "hi there".to_string()
            },
            AssistantEvent::Tool {
                name: "list_todos".to_string()
            },
            AssistantEvent::TurnEnd { error: None },
        ]
    );
    orch.shutdown().await;
}

#[tokio::test]
async fn a_second_turn_reuses_the_same_session() {
    let (orch, _dir) = setup(FAKE_CLAUDE);
    let mut rx = orch.subscribe_events();

    orch.assistant_send("first").await.expect("first send");
    collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    orch.assistant_send("second").await.expect("second send");
    let events = collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;

    // No second `Started`: the child from the first turn is still alive.
    assert_eq!(
        events,
        vec![
            AssistantEvent::Message {
                text: "hi there".to_string()
            },
            AssistantEvent::Tool {
                name: "list_todos".to_string()
            },
            AssistantEvent::TurnEnd { error: None },
        ]
    );
    orch.shutdown().await;
}

#[tokio::test]
async fn a_session_that_dies_reports_exited_and_respawns_on_the_next_turn() {
    let (orch, _dir) = setup(DYING_CLAUDE);
    let mut rx = orch.subscribe_events();

    orch.assistant_send("hello").await.expect("send");
    let events = collect_until(&mut rx, |e| matches!(e, AssistantEvent::Exited)).await;
    assert_eq!(events, vec![AssistantEvent::Exited]);

    // A dead session is replaced rather than written to, so the next turn
    // spawns a fresh child instead of failing on a broken pipe.
    orch.assistant_send("again").await.expect("send after exit");
    let events = collect_until(&mut rx, |e| matches!(e, AssistantEvent::Exited)).await;
    assert_eq!(events, vec![AssistantEvent::Exited]);
    orch.shutdown().await;
}

#[tokio::test]
async fn shutdown_kills_the_session() {
    let (orch, _dir) = setup(FAKE_CLAUDE);
    let mut rx = orch.subscribe_events();

    orch.assistant_send("hello").await.expect("send");
    collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    orch.shutdown().await;

    let events = collect_until(&mut rx, |e| matches!(e, AssistantEvent::Exited)).await;
    assert_eq!(events, vec![AssistantEvent::Exited]);
}

#[tokio::test]
async fn the_session_is_launched_against_podiums_own_mcp_endpoint() {
    let (orch, dir) = setup(ARGV_RECORDING_CLAUDE);
    let config_dir = dir.path().join("mcp");
    orch.set_mcp_connect_info(McpConnectInfo {
        url: "http://127.0.0.1:39217".to_string(),
        token: "sekret-token".to_string(),
        config_dir: config_dir.clone(),
    });

    orch.assistant_send("hello").await.expect("send");
    let args = recorded_argv(dir.path()).await;
    // The assistant's own (gated) MCP config, and an identity prompt telling
    // it what it is. `--strict-mcp-config` is deliberately absent: the user's
    // own MCP servers (mail, Slack, …) must stay available.
    assert_eq!(
        arg_after(&args, "--mcp-config"),
        Some(
            config_dir
                .join("assistant.json")
                .to_string_lossy()
                .into_owned()
        ),
    );
    let prompt = arg_after(&args, "--append-system-prompt").expect("identity prompt passed");
    assert!(prompt.contains("Podium"), "{prompt}");
    assert!(!args.iter().any(|a| a == "--strict-mcp-config"));

    orch.shutdown().await;
}

#[tokio::test]
async fn the_transcript_and_session_survive_a_restart() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = setup_in(dir.path(), FAKE_CLAUDE);
    let mut rx = orch.subscribe_events();

    orch.assistant_send("what is open?").await.expect("send");
    collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    orch.shutdown().await;

    // A second orchestrator over the same data dir is what a restart looks
    // like: the panel replays these rows.
    let restarted = setup_in(dir.path(), ARGV_RECORDING_CLAUDE);
    let rows: Vec<(TranscriptRole, String)> = restarted
        .assistant_transcript()
        .into_iter()
        .map(|e| (e.role, e.text))
        .collect();
    assert_eq!(
        rows,
        vec![
            (TranscriptRole::User, "what is open?".to_string()),
            (TranscriptRole::Assistant, "hi there".to_string()),
            (TranscriptRole::Tool, "list_todos".to_string()),
        ]
    );

    // …and the next turn picks Claude's own session back up rather than
    // starting a stranger.
    restarted.assistant_send("and now?").await.expect("send");
    let args = recorded_argv(dir.path()).await;
    assert_eq!(
        arg_after(&args, "--resume"),
        Some("fake-session".to_string())
    );
    restarted.shutdown().await;
}

#[tokio::test]
async fn a_new_conversation_drops_the_transcript_and_the_session_quietly() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = setup_in(dir.path(), FAKE_CLAUDE);
    let mut rx = orch.subscribe_events();

    orch.assistant_send("hello").await.expect("send");
    collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    assert!(!orch.assistant_transcript().is_empty());

    orch.assistant_new_conversation(false).await;
    assert!(orch.assistant_transcript().is_empty());
    // Killing the old session is Podium's doing, so it must not surface as
    // "the assistant session ended" in the freshly cleared panel.
    let quiet = timeout(Duration::from_millis(500), rx.recv()).await;
    assert!(quiet.is_err(), "unexpected event after a new conversation");

    // Nothing left to resume either.
    let fresh = setup_in(dir.path(), ARGV_RECORDING_CLAUDE);
    fresh.assistant_send("hello again").await.expect("send");
    let args = recorded_argv(dir.path()).await;
    assert_eq!(arg_after(&args, "--resume"), None);
    fresh.shutdown().await;
    orch.shutdown().await;
}

#[tokio::test]
async fn a_session_id_that_no_longer_starts_is_forgotten() {
    let dir = tempfile::tempdir().expect("tempdir");
    // A stored id Claude has since pruned: resuming it fails at launch.
    std::fs::write(
        dir.path().join("assistant.json"),
        r#"{"sessionId":"stale-session","transcript":[]}"#,
    )
    .expect("seed conversation");
    let orch = setup_in(dir.path(), DYING_CLAUDE);
    let mut rx = orch.subscribe_events();

    orch.assistant_send("hello").await.expect("send");
    collect_until(&mut rx, |e| matches!(e, AssistantEvent::Exited)).await;

    // The next attempt must not carry the same doomed `--resume` forever.
    let stored = std::fs::read_to_string(dir.path().join("assistant.json")).expect("read");
    assert!(!stored.contains("stale-session"), "{stored}");
    orch.shutdown().await;
}

#[tokio::test]
async fn the_memory_file_is_injected_into_the_session_prompt() {
    let (orch, dir) = setup(ARGV_RECORDING_CLAUDE);

    orch.set_assistant_memory("Prefers short answers. Ships on Fridays.")
        .expect("store memory");
    assert_eq!(
        orch.assistant_memory(),
        "Prefers short answers. Ships on Fridays."
    );
    assert!(dir.path().join("assistant-memory.md").exists());

    orch.assistant_send("hello").await.expect("send");
    recorded_argv(dir.path()).await;
    // The memory is a multi-line block inside the identity prompt, so assert
    // on the whole recorded argv rather than one line of it.
    let argv = std::fs::read_to_string(dir.path().join("argv.txt")).expect("read argv");
    assert!(argv.contains("# Your memory"), "{argv}");
    assert!(argv.contains("Ships on Fridays"), "{argv}");
    orch.shutdown().await;
}

/// The `--disallowedTools` value of every session spawned so far, in order.
fn spawned_disallowed(dir: &Path) -> Vec<String> {
    std::fs::read_to_string(dir.join("disallowed.txt"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

/// The `--resume` id of every session spawned so far (`-` = none), in order.
fn spawned_resumed(dir: &Path) -> Vec<String> {
    std::fs::read_to_string(dir.join("resumed.txt"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

const OPEN: &str = "Edit,Write,NotebookEdit,Bash,Agent,Task";
const BLOCKED: &str = "Edit,Write,NotebookEdit,Bash,Agent,Task,SendMessage";

#[tokio::test]
async fn propose_all_also_refuses_send_message() {
    let (orch, dir) = setup(ARGV_RECORDING_CLAUDE);
    orch.set_assistant_autonomy(AutonomyMode::ProposeAll)
        .await
        .expect("set autonomy");

    orch.assistant_send("hello").await.expect("send");
    let args = recorded_argv(dir.path()).await;

    // SendMessage is the CLI's own tool, which Podium's gate never sees: a
    // push go-ahead sent that way would skip the card propose-all promises.
    assert_eq!(
        arg_after(&args, "--disallowedTools"),
        Some("Edit,Write,NotebookEdit,Bash,Agent,Task,SendMessage".to_string())
    );
    orch.shutdown().await;
}

#[tokio::test]
async fn an_autonomy_change_replaces_an_idle_session_only_when_send_message_flips() {
    let (orch, dir) = setup(SPAWN_RECORDING_CLAUDE);
    let mut rx = orch.subscribe_events();
    let turn_end = |e: &AssistantEvent| matches!(e, AssistantEvent::TurnEnd { .. });

    orch.assistant_send("one").await.expect("send");
    collect_until(&mut rx, turn_end).await;

    // full ↔ confirm-destructive leaves SendMessage alone: same session.
    orch.set_assistant_autonomy(AutonomyMode::Full)
        .await
        .expect("set autonomy");
    orch.assistant_send("two").await.expect("send");
    collect_until(&mut rx, turn_end).await;
    assert_eq!(spawned_disallowed(dir.path()).len(), 1);

    // Into propose-all: the idle session is replaced before the next turn.
    orch.set_assistant_autonomy(AutonomyMode::ProposeAll)
        .await
        .expect("set autonomy");
    orch.assistant_send("three").await.expect("send");
    let turn = collect_until(&mut rx, turn_end).await;
    assert!(turn.contains(&AssistantEvent::Message {
        text: "echo:three".to_string()
    }));
    assert_eq!(
        spawned_disallowed(dir.path()),
        vec![OPEN.to_string(), BLOCKED.to_string()]
    );
    // The replacement picks the same conversation back up.
    assert_eq!(spawned_resumed(dir.path()), ["-", "fake-session"]);

    // And back out of propose-all: SendMessage returns, again resuming.
    orch.set_assistant_autonomy(AutonomyMode::Full)
        .await
        .expect("set autonomy");
    orch.assistant_send("four").await.expect("send");
    collect_until(&mut rx, turn_end).await;
    assert_eq!(
        spawned_disallowed(dir.path()),
        vec![OPEN.to_string(), BLOCKED.to_string(), OPEN.to_string()]
    );
    assert_eq!(
        spawned_resumed(dir.path()),
        ["-", "fake-session", "fake-session"]
    );
    orch.shutdown().await;
}

#[tokio::test]
async fn a_stored_propose_all_applies_to_the_first_session() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("agents.json"),
        r#"{"assistant":{"autonomy":"propose-all"}}"#,
    )
    .expect("write settings");
    let orch = setup_in(dir.path(), SPAWN_RECORDING_CLAUDE);
    orch.set_agent_settings_path(dir.path().join("agents.json"));
    let mut rx = orch.subscribe_events();

    orch.assistant_send("one").await.expect("send");
    collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    assert_eq!(spawned_disallowed(dir.path()), vec![BLOCKED.to_string()]);
    orch.shutdown().await;
}

#[tokio::test]
async fn a_failed_respawn_at_turn_end_reports_the_waiting_messages() {
    let dir = tempfile::tempdir().expect("tempdir");
    let work = dir.path().join("work");
    std::fs::create_dir(&work).expect("mkdir");
    let orch = Orchestrator::new();
    orch.configure_assistant(AssistantConfig {
        command: write_fake(dir.path(), SPAWN_RECORDING_CLAUDE)
            .to_string_lossy()
            .into_owned(),
        cwd: Some(work.clone()),
        data_dir: Some(dir.path().to_path_buf()),
    });
    let mut rx = orch.subscribe_events();

    orch.assistant_send("slow turn").await.expect("send");
    collect_until(&mut rx, |e| matches!(e, AssistantEvent::Started { .. })).await;
    orch.set_assistant_autonomy(AutonomyMode::ProposeAll)
        .await
        .expect("set autonomy");
    assert!(!orch.assistant_send("queued").await.expect("send"));
    // The replacement cannot start without its working directory.
    std::fs::remove_dir(&work).expect("rmdir");

    let seen = collect_until(&mut rx, |e| matches!(e, AssistantEvent::Exited)).await;
    assert!(
        seen.iter().any(|e| matches!(e,
            AssistantEvent::QueueNotice { text } if text.contains("queued"))),
        "{seen:?}"
    );
    orch.shutdown().await;
}

#[tokio::test]
async fn an_autonomy_change_mid_turn_waits_for_the_turn_to_end() {
    let (orch, dir) = setup(SPAWN_RECORDING_CLAUDE);
    let mut rx = orch.subscribe_events();
    let turn_end = |e: &AssistantEvent| matches!(e, AssistantEvent::TurnEnd { .. });

    orch.assistant_send("slow turn").await.expect("send");
    // The fake records its flags before it announces itself.
    collect_until(&mut rx, |e| matches!(e, AssistantEvent::Started { .. })).await;
    orch.set_assistant_autonomy(AutonomyMode::ProposeAll)
        .await
        .expect("set autonomy");
    // The running turn is never cut off for it.
    assert_eq!(spawned_disallowed(dir.path()).len(), 1);
    let delivered = orch.assistant_send("queued").await.expect("send");
    assert!(!delivered, "the second message waits for the slow turn");

    // The slow turn finishes in the old session; the waiting message then
    // goes to a replacement that refuses SendMessage.
    let first = collect_until(&mut rx, turn_end).await;
    assert!(first.contains(&AssistantEvent::Message {
        text: "echo:slow turn".to_string()
    }));
    let second = collect_until(&mut rx, turn_end).await;
    assert!(second.contains(&AssistantEvent::Message {
        text: "echo:queued".to_string()
    }));
    assert_eq!(
        spawned_disallowed(dir.path()),
        vec![OPEN.to_string(), BLOCKED.to_string()]
    );
    assert_eq!(spawned_resumed(dir.path()), ["-", "fake-session"]);
    orch.shutdown().await;
}

#[tokio::test]
async fn the_session_may_never_edit_files_itself() {
    let (orch, dir) = setup(ARGV_RECORDING_CLAUDE);

    orch.assistant_send("hello").await.expect("send");
    let args = recorded_argv(dir.path()).await;

    // The assistant delegates code work to spawned agents; the CLI itself
    // refuses the file-editing and shell tools. Loosening this line would let
    // it write code straight into the user's projects. The CLI's own
    // subagents (`Agent`, once `Task`) are refused too: its work goes to
    // Podium sub-agents, which do not hold its turn.
    assert_eq!(
        arg_after(&args, "--disallowedTools"),
        Some("Edit,Write,NotebookEdit,Bash,Agent,Task".to_string())
    );
    // bypassPermissions is required for -p/stream-json mode to make any
    // progress (no TTY for an interactive prompt) — safe only because the
    // disallowed-tools deny list above still wins over it.
    assert_eq!(
        arg_after(&args, "--permission-mode"),
        Some("bypassPermissions".to_string())
    );
    orch.shutdown().await;
}

#[tokio::test]
async fn the_session_accepts_peer_messages_and_carries_a_verifiable_name() {
    let (orch, dir) = setup(ARGV_RECORDING_CLAUDE);

    orch.assistant_send("hello").await.expect("send");
    let args = recorded_argv(dir.path()).await;

    // This session bypasses permission prompts, so without an explicit
    // accept the CLI holds every message from a prompting session (every
    // Podium-spawned agent) for an approval a `-p` session has no TTY to
    // show — the message would simply expire after `dialogExpiry`. The
    // accept goes in this session's own --settings, never the user's file.
    assert_eq!(
        arg_after(&args, "--settings")
            .map(|v| serde_json::from_str::<serde_json::Value>(&v).expect("valid json")),
        Some(serde_json::json!({ "crossSessionInbound": "accept" })),
    );

    // The name is what lets Podium resolve a peer message back to this
    // session, instead of the model being asked to trust what it claims.
    let name = arg_after(&args, "-n").expect("-n passed");
    let tag = orch.assistant_peer_tag();
    assert_eq!(name, podium_core::agent::peer_session_name(&tag));
    assert!(podium_core::agent::peer_name_carries(&name, &tag));

    orch.shutdown().await;
}

#[tokio::test]
async fn a_terminals_own_replies_do_not_count_as_the_user_typing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = setup_in(dir.path(), FAKE_CLAUDE);
    let project = orch
        .open_project(dir.path().to_path_buf())
        .await
        .expect("open project");
    let agent = orch
        .add_process(project, agent_spec("cat", dir.path()))
        .await
        .expect("add agent");
    orch.start_process(agent).await.expect("start agent");
    assert!(orch.last_user_input(agent).is_none());

    // A focus report, as xterm.js sends on its own.
    orch.write_stdin(agent, b"\x1b[I").await.expect("write");
    assert!(orch.last_user_input(agent).is_none());

    orch.write_stdin(agent, b"y\n").await.expect("write");
    assert!(orch.last_user_input(agent).is_some());
    orch.shutdown().await;
}

#[tokio::test]
async fn a_nudge_with_nobody_chatting_starts_the_session_itself() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = Arc::new(setup_in(dir.path(), FAKE_CLAUDE));
    let mut rx = orch.subscribe_events();

    // Nobody has chatted, so there is no session — the nudge must start one
    // rather than wait for the user to happen to type. (A fresh session is
    // not a stranger: every app start clears the conversation anyway, and
    // the memory file carries the continuity.)
    orch.assistant_nudge("[Podium] Fix the login redirect".to_string())
        .await;

    let notice = next_notice(&mut rx).await;
    assert!(notice.contains("Fix the login redirect"), "{notice}");
    // And it really ran a turn, unprompted.
    collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    orch.shutdown().await;
}

#[tokio::test]
async fn a_pending_proposal_dies_with_its_project() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = setup_in(dir.path(), FAKE_CLAUDE);
    let mut rx = orch.subscribe_events();
    let project = orch
        .open_project(dir.path().to_path_buf())
        .await
        .expect("open project");

    let id = orch.propose_assistant_action(
        "set_todo_archived".to_string(),
        "{}".to_string(),
        Some(project),
        Box::new(|| Box::pin(async { Ok("archived".to_string()) })),
    );
    assert_eq!(orch.assistant_proposals().len(), 1);

    orch.close_project(project).await.expect("close project");

    // Confirming it later could only fail, so the card resolves itself with
    // the reason instead of waiting for a user who cannot help.
    assert!(orch.assistant_proposals().is_empty());
    let events = collect_until(&mut rx, |e| {
        matches!(e, AssistantEvent::ProposalResolved { .. })
    })
    .await;
    assert_eq!(
        events.last(),
        Some(&AssistantEvent::ProposalResolved {
            id,
            approved: false,
            error: Some("its project was closed".to_string()),
        })
    );
    orch.shutdown().await;
}

#[tokio::test]
async fn turning_the_assistant_off_drops_its_pending_proposals() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = setup_in(dir.path(), FAKE_CLAUDE);
    orch.propose_assistant_action(
        "set_todo_archived".to_string(),
        "{}".to_string(),
        None,
        Box::new(|| Box::pin(async { Ok("archived".to_string()) })),
    );
    assert_eq!(orch.assistant_proposals().len(), 1);

    orch.set_assistant_enabled(false).await.expect("off");

    assert!(orch.assistant_proposals().is_empty());
    assert!(orch.list_subagents().is_empty());
    orch.shutdown().await;
}

#[tokio::test]
async fn queued_messages_are_delivered_one_per_turn_in_order() {
    let (orch, _dir) = setup(ECHOING_CLAUDE);
    let mut rx = orch.subscribe_events();

    orch.assistant_send("first").await.expect("send first");
    // Busy the instant `send` returns (in-flight is set before the child
    // even has a chance to answer) — these must queue, not interleave.
    orch.assistant_send("second").await.expect("queue second");
    orch.assistant_send("third").await.expect("queue third");

    let turn1 = collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    assert!(turn1.contains(&AssistantEvent::Message {
        text: "echo:first".to_string()
    }));
    assert!(
        !turn1.iter().any(|e| matches!(e, AssistantEvent::Message { text } if text.contains("second") || text.contains("third"))),
        "queued messages must not interleave into the running turn: {turn1:?}"
    );

    // The oldest queued message becomes its own turn once the first ends,
    // announced so the UI can promote its waiting row into the ordinary log.
    let turn2 = collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    assert!(turn2.contains(&AssistantEvent::QueueItemDelivered {
        text: "second".to_string(),
        reply_to: None,
    }));
    assert!(turn2.contains(&AssistantEvent::Message {
        text: "echo:second".to_string()
    }));

    // …and the next one after that — never merged together.
    let turn3 = collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    assert!(turn3.contains(&AssistantEvent::Message {
        text: "echo:third".to_string()
    }));

    orch.shutdown().await;
}

#[tokio::test]
async fn a_message_sent_during_podiums_own_turn_reports_itself_as_queued() {
    let (orch, _dir) = setup(ECHOING_CLAUDE);
    let mut rx = orch.subscribe_events();

    // The external-sources sweep: Podium's own turn. It publishes no busy
    // signal the panel could read, only its (folded) chat row once delivered.
    orch.assistant_poll("[Podium] check Slack".to_string())
        .await;

    // So the panel cannot tell the session is busy, and the answer has to
    // come from here: this went on the queue, not into the session. Guessing
    // it instead is what showed the message twice — once as an optimistic
    // chat bubble, once as the waiting row `QueueChanged` then added.
    assert!(
        !orch
            .assistant_send("start the release")
            .await
            .expect("send"),
        "a message sent behind Podium's own turn must report itself as queued"
    );

    // The sweep's own turn runs first and answers the sweep, not the user.
    let sweep = collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    assert!(
        sweep
            .iter()
            .any(|e| matches!(e, AssistantEvent::Message { text } if text.contains("check Slack"))),
        "{sweep:?}"
    );
    // Its row, so the panel can fold the sweep's actions as Podium's own —
    // and ahead of the turn's own output, which is what the panel groups by.
    let notice = sweep
        .iter()
        .position(|e| matches!(e, AssistantEvent::Notice { text } if text.contains("check Slack")))
        .unwrap_or_else(|| panic!("no nudge row: {sweep:?}"));
    let first_output = sweep
        .iter()
        .position(|e| {
            matches!(
                e,
                AssistantEvent::Message { .. } | AssistantEvent::Tool { .. }
            )
        })
        .expect("the turn produced output");
    assert!(notice < first_output, "{sweep:?}");

    // Then the user's message becomes its own turn, announced exactly once.
    let turn = collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    let delivered = turn
        .iter()
        .filter(|e| {
            matches!(e, AssistantEvent::QueueItemDelivered { text, .. } if text == "start the release")
        })
        .count();
    assert_eq!(delivered, 1, "{turn:?}");

    orch.shutdown().await;
}

#[tokio::test]
async fn a_message_sent_into_an_idle_session_reports_itself_as_delivered() {
    let (orch, _dir) = setup(ECHOING_CLAUDE);

    assert!(
        orch.assistant_send("first").await.expect("send first"),
        "nothing was running, so this went straight in"
    );
    assert!(
        !orch.assistant_send("second").await.expect("send second"),
        "the first turn is in flight, so this one waits"
    );

    orch.shutdown().await;
}

#[tokio::test]
async fn a_queued_message_leaves_the_waiting_list_before_it_is_announced() {
    let (orch, _dir) = setup(ECHOING_CLAUDE);
    let mut rx = orch.subscribe_events();

    orch.assistant_send("first").await.expect("send first");
    orch.assistant_send("second").await.expect("queue second");

    collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    // The panel applies these in order and renders between them, so the
    // queue snapshot that drops "second" has to come first — the other way
    // round leaves a frame with the message in the log *and* still waiting.
    let turn2 = collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    let queue_shrank = turn2
        .iter()
        .position(|e| matches!(e, AssistantEvent::QueueChanged { items } if items.is_empty()));
    let announced = turn2
        .iter()
        .position(|e| matches!(e, AssistantEvent::QueueItemDelivered { .. }));
    assert!(
        matches!((queue_shrank, announced), (Some(q), Some(a)) if q < a),
        "{turn2:?}"
    );

    orch.shutdown().await;
}

#[tokio::test]
async fn a_turn_that_ends_in_error_still_advances_the_queue() {
    let (orch, _dir) = setup(ERRORS_ONCE_THEN_OK_CLAUDE);
    let mut rx = orch.subscribe_events();

    orch.assistant_send("first").await.expect("send first");
    orch.assistant_send("second").await.expect("queue second");

    let turn1 = collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    assert_eq!(
        turn1.last(),
        Some(&AssistantEvent::TurnEnd {
            error: Some("error_max_turns".to_string())
        })
    );

    // The queue still drains despite the failure — the second message gets
    // its own (successful) turn right after.
    let turn2 = collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    assert!(turn2.contains(&AssistantEvent::Message {
        text: "recovered".to_string()
    }));
    orch.shutdown().await;
}

#[tokio::test]
async fn interrupt_stops_the_turn_and_delivers_the_queued_message_right_away() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = setup_in(dir.path(), HANGING_CLAUDE);
    let mut rx = orch.subscribe_events();

    orch.assistant_send("hang please").await.expect("send");
    // Wait for the session id so the respawn below can `--resume` it.
    collect_until(&mut rx, |e| matches!(e, AssistantEvent::Started { .. })).await;

    orch.assistant_send("queued while hanging")
        .await
        .expect("queue while the turn hangs");

    orch.assistant_interrupt().await.expect("interrupt");

    // The interruption itself is a visible chat line, not a silent cut.
    let rows = orch.assistant_transcript();
    assert!(
        rows.iter().any(|r| r.text.contains("interrupted")),
        "{rows:?}"
    );

    // The waiting message is handed over immediately — no `TurnEnd` for the
    // killed turn was ever coming.
    let turn = collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    assert!(turn.contains(&AssistantEvent::Message {
        text: "echo:queued while hanging".to_string()
    }));

    orch.shutdown().await;
}

#[tokio::test]
async fn interrupt_with_nothing_running_does_nothing() {
    let (orch, _dir) = setup(FAKE_CLAUDE);
    let mut rx = orch.subscribe_events();

    // No session at all yet: nothing to stop, nothing to report.
    orch.assistant_interrupt().await.expect("interrupt");
    assert!(rx.try_recv().is_err());
    orch.shutdown().await;
}

#[tokio::test]
async fn a_session_that_crashes_mid_turn_reports_the_queued_message_as_undelivered() {
    let (orch, _dir) = setup(DIES_MID_TURN_CLAUDE);
    let mut rx = orch.subscribe_events();

    orch.assistant_send("first").await.expect("send first");
    // Busy the moment `send` returns — queues rather than being lost when
    // the session dies without ever finishing the first turn.
    orch.assistant_send("second").await.expect("queue second");

    collect_until(&mut rx, |e| matches!(e, AssistantEvent::Exited)).await;

    let rows = orch.assistant_transcript();
    assert!(
        rows.iter()
            .any(|r| r.text.contains("second") && r.text.contains("delivered")),
        "the queued message must be reported, not silently dropped: {rows:?}"
    );
    orch.shutdown().await;
}

#[tokio::test]
async fn editing_and_removing_a_waiting_message_changes_what_is_delivered() {
    let (orch, _dir) = setup(ECHOING_CLAUDE);
    let mut rx = orch.subscribe_events();

    orch.assistant_send("first").await.expect("send first");
    orch.assistant_send("edit me").await.expect("queue");
    orch.assistant_send("remove me").await.expect("queue");

    // Wait for the snapshot that carries both queued messages (the first one
    // published only has "edit me" — "remove me" is queued a moment later).
    let events = collect_until(
        &mut rx,
        |e| matches!(e, AssistantEvent::QueueChanged { items } if items.len() == 2),
    )
    .await;
    let ids = match events.last() {
        Some(AssistantEvent::QueueChanged { items }) => items.clone(),
        other => panic!("expected a queue snapshot with 2 items, got {other:?}"),
    };
    let edit_id = ids[0].id;
    let remove_id = ids[1].id;

    orch.assistant_queue_edit(edit_id, "edited")
        .await
        .expect("edit");
    orch.assistant_queue_remove(remove_id)
        .await
        .expect("remove");

    // First turn's own reply — not under test here, just drained out of the
    // way so the next `collect_until` starts clean.
    collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;

    // Only the edited text is delivered — the removed one never is.
    let turn2 = collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    assert!(turn2.contains(&AssistantEvent::Message {
        text: "echo:edited".to_string()
    }));
    assert!(!turn2
        .iter()
        .any(|e| matches!(e, AssistantEvent::Message { text } if text.contains("remove me"))));

    orch.shutdown().await;
}

#[tokio::test]
async fn send_now_pushes_a_waiting_message_into_the_running_turn() {
    let (orch, _dir) = setup(ECHOING_CLAUDE);
    let mut rx = orch.subscribe_events();

    orch.assistant_send("first").await.expect("send first");
    // Busy the instant `send` returns, so this one waits.
    orch.assistant_send("second").await.expect("queue second");

    let events = collect_until(
        &mut rx,
        |e| matches!(e, AssistantEvent::QueueChanged { items } if items.len() == 1),
    )
    .await;
    let id = match events.last() {
        Some(AssistantEvent::QueueChanged { items }) => items[0].id,
        other => panic!("expected a queue snapshot with 1 item, got {other:?}"),
    };

    orch.assistant_queue_send_now(id).await.expect("send now");

    let user_rows: Vec<_> = orch
        .assistant_transcript()
        .into_iter()
        .filter(|r| r.role == TranscriptRole::User)
        .map(|r| r.text)
        .collect();
    assert_eq!(
        user_rows,
        vec!["first".to_string(), "second".to_string()],
        "send now must write into the live session, not wait for the turn to end"
    );

    orch.shutdown().await;
}

#[tokio::test]
async fn send_now_refuses_a_message_that_is_not_waiting() {
    let (orch, _dir) = setup(ECHOING_CLAUDE);
    // Nothing is queued: the id cannot match anything.
    let err = orch
        .assistant_queue_send_now(PendingId::new())
        .await
        .expect_err("unknown id refused");
    assert!(matches!(err, CoreError::QueuedMessageNotFound), "{err:?}");
    orch.shutdown().await;
}

#[tokio::test]
async fn a_nudge_sent_while_busy_waits_its_turn() {
    let (orch, _dir) = setup(ECHOING_CLAUDE);
    let mut rx = orch.subscribe_events();

    orch.assistant_send("first").await.expect("send first");
    // A nudge is Podium's own input: it queues like everything else, and
    // unlike a user message it has no "send now" escape hatch.
    orch.assistant_nudge("[Podium] an agent finished".to_string())
        .await;

    let events = collect_until(
        &mut rx,
        |e| matches!(e, AssistantEvent::QueueChanged { items } if items.len() == 1),
    )
    .await;
    assert!(
        matches!(
            events.last(),
            Some(AssistantEvent::QueueChanged { items })
                if items[0].text.contains("an agent finished")
        ),
        "{events:?}"
    );

    orch.shutdown().await;
}

#[tokio::test]
async fn nudges_that_piled_up_are_delivered_as_one_turn_ahead_of_the_user() {
    // Podium's own status lines used to go out one per turn, so after a
    // quiet spell the user's next message waited behind the whole backlog.
    let (orch, dir) = setup(RECORDS_STDIN_CLAUDE);
    let mut rx = orch.subscribe_events();

    // Occupy the session so everything after this has to wait.
    orch.assistant_send("first").await.expect("send first");
    orch.assistant_nudge("[Podium] an agent finished".to_string())
        .await;
    orch.assistant_nudge("[Podium] another agent crashed".to_string())
        .await;
    // Repeated verbatim, the way the 6-hourly sweep does: must not stack.
    orch.assistant_nudge("[Podium] an agent finished".to_string())
        .await;
    orch.assistant_send("what is open?").await.expect("queue");

    // First turn, then the merged nudge turn, then the user's own.
    for _ in 0..3 {
        collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    }

    let lines = recorded_stdin(dir.path(), 3).await;
    let text_of = |i: usize| {
        lines[i]
            .pointer("/message/content/0/text")
            .and_then(|t| t.as_str())
            .expect("text block")
            .to_string()
    };
    assert_eq!(text_of(0), "first");
    let merged = text_of(1);
    assert!(merged.contains("an agent finished"), "{merged}");
    assert!(merged.contains("another agent crashed"), "{merged}");
    assert_eq!(
        merged.matches("an agent finished").count(),
        1,
        "the repeated nudge was deduped: {merged}"
    );
    assert_eq!(
        text_of(2),
        "what is open?",
        "the user is not stuck behind it"
    );

    orch.shutdown().await;
}

#[tokio::test]
async fn an_image_attachment_reaches_the_childs_stdin_intact() {
    let (orch, dir) = setup(RECORDS_STDIN_CLAUDE);
    let mut rx = orch.subscribe_events();

    let attachments = vec![Attachment::Image {
        name: "shot.png".to_string(),
        media_type: "image/png".to_string(),
        data: "Zm9v".to_string(),
    }];
    orch.assistant_send_with_attachments("what colour is this?", attachments)
        .await
        .expect("send");
    collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;

    let lines = recorded_stdin(dir.path(), 1).await;
    let content = lines[0].pointer("/message/content").expect("content");
    assert_eq!(content[0]["type"], "text");
    assert_eq!(content[0]["text"], "what colour is this?");
    assert_eq!(content[1]["type"], "image");
    assert_eq!(content[1]["source"]["media_type"], "image/png");
    assert_eq!(content[1]["source"]["data"], "Zm9v");

    orch.shutdown().await;
}

#[tokio::test]
async fn a_path_attachment_is_passed_through_verbatim() {
    let (orch, dir) = setup(RECORDS_STDIN_CLAUDE);
    let mut rx = orch.subscribe_events();

    let attachments = vec![Attachment::Path {
        path: "/abs/notes.txt".to_string(),
    }];
    orch.assistant_send_with_attachments("look at this", attachments)
        .await
        .expect("send");
    collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;

    let lines = recorded_stdin(dir.path(), 1).await;
    let text = lines[0]
        .pointer("/message/content/0/text")
        .and_then(|t| t.as_str())
        .expect("text block");
    assert!(text.contains("/abs/notes.txt"), "{text}");

    orch.shutdown().await;
}

#[tokio::test]
async fn an_over_limit_attachment_is_reported_but_the_rest_of_the_message_still_sends() {
    let (orch, dir) = setup(RECORDS_STDIN_CLAUDE);
    let mut rx = orch.subscribe_events();

    let attachments = vec![
        Attachment::Text {
            name: "paste.txt".to_string(),
            text: "x".repeat(200_000),
        },
        Attachment::Path {
            path: "/abs/notes.txt".to_string(),
        },
    ];
    orch.assistant_send_with_attachments("see attached", attachments)
        .await
        .expect("send");

    // The refused attachment is reported as a Podium-owned chat notice...
    let events = collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    assert!(
        events.iter().any(
            |e| matches!(e, AssistantEvent::QueueNotice { text } if text.contains("paste.txt"))
        ),
        "{events:?}"
    );

    // ...and the rest of the message — including the attachment that was
    // within the limits — still goes out.
    let lines = recorded_stdin(dir.path(), 1).await;
    let text = lines[0]
        .pointer("/message/content/0/text")
        .and_then(|t| t.as_str())
        .expect("text block");
    assert!(text.contains("see attached"), "{text}");
    assert!(text.contains("/abs/notes.txt"), "{text}");
    assert!(!text.contains("paste.txt"), "{text}");

    orch.shutdown().await;
}

#[tokio::test]
async fn a_queued_message_keeps_its_attachment_until_delivered() {
    let (orch, dir) = setup(RECORDS_STDIN_CLAUDE);
    let mut rx = orch.subscribe_events();

    orch.assistant_send("first").await.expect("send first");
    let attachments = vec![Attachment::Path {
        path: "/abs/report.pdf".to_string(),
    }];
    orch.assistant_send_with_attachments("second", attachments)
        .await
        .expect("queue second with an attachment");

    // First turn's own reply, drained out of the way.
    collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    // The queued message becomes its own turn once the first ends.
    collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;

    let lines = recorded_stdin(dir.path(), 2).await;
    let text = lines[1]
        .pointer("/message/content/0/text")
        .and_then(|t| t.as_str())
        .expect("text block");
    assert!(text.contains("second"), "{text}");
    assert!(text.contains("/abs/report.pdf"), "{text}");

    orch.shutdown().await;
}

// -- the external sweep (slow lane) and its silence contract ------------

#[tokio::test]
async fn a_reply_that_is_only_the_sentinel_never_reaches_the_user() {
    let (orch, _dir) = setup(SILENT_CLAUDE);
    let mut rx = orch.subscribe_events();

    orch.assistant_send("anything to act on?")
        .await
        .expect("send");
    let events = collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;

    // No `Message` at all: the turn came and went without a word. That is
    // also what keeps the panel from firing a notification for it.
    assert_eq!(
        events,
        vec![
            AssistantEvent::Started {
                session_id: "fake-session".to_string()
            },
            AssistantEvent::TurnEnd { error: None },
        ]
    );
    // And it is not in the transcript either — only the user's own row.
    let roles: Vec<_> = orch
        .assistant_transcript()
        .into_iter()
        .map(|r| r.role)
        .collect();
    assert_eq!(roles, vec![TranscriptRole::User]);
    orch.shutdown().await;
}

#[tokio::test]
async fn a_reply_that_merely_mentions_the_sentinel_is_a_real_reply() {
    let (orch, _dir) = setup(MENTIONS_SENTINEL_CLAUDE);
    let mut rx = orch.subscribe_events();

    orch.assistant_send("anything to act on?")
        .await
        .expect("send");
    let events = collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;

    assert!(
        events.contains(&AssistantEvent::Message {
            text: "Not NOTHING_TO_REPORT: a deploy is waiting on you.".to_string()
        }),
        "{events:?}"
    );
    orch.shutdown().await;
}

/// The sweep's empty answer, as shell for `sweep_says`.
const NOTHING_WAITING: &str = r#"{\"messages\":[]}"#;

#[tokio::test]
async fn the_external_sweep_asks_about_the_enabled_sources() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = Arc::new(setup_in(
        dir.path(),
        &sweep_fake(&sweep_says(NOTHING_WAITING)),
    ));
    slack_every_tick(&orch);
    podium_core::proactivity::spawn(&orch, fast_polling());

    // The sweep's own session gets the question.
    let lines = recorded_lines(dir.path(), "sweep-stdin.jsonl", 1).await;
    let text = turn_text(&lines[0]);
    assert!(text.contains("Look at Slack and list"), "{text}");
    assert!(
        !text.contains("Microsoft Teams"),
        "disabled source asked about: {text}"
    );
    // The full set, as JSON, every time: no "since you last looked".
    assert!(text.contains("from the last 2 days"), "{text}");
    assert!(text.contains(r#"{"messages":[{"source":"#), "{text}");
    assert!(text.contains(r#"reply {"messages":[]}"#), "{text}");
    assert!(!text.contains("last looked"), "{text}");
    orch.shutdown().await;
}

#[tokio::test]
async fn the_sweep_runs_on_haiku_in_a_fresh_session_and_a_quiet_one_reaches_nobody() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = Arc::new(setup_in(
        dir.path(),
        &sweep_fake(&sweep_says(NOTHING_WAITING)),
    ));
    let mut rx = orch.subscribe_events();
    slack_every_tick(&orch);
    podium_core::proactivity::spawn(&orch, fast_polling());

    // Three sweeps done, each in a session of its own, none resumed.
    let spawns = recorded_lines(dir.path(), "sweep-spawns.txt", 3).await;
    assert!(spawns.iter().all(|s| s == "-"), "{spawns:?}");
    let argv: Vec<String> = std::fs::read_to_string(dir.path().join("sweep-argv.txt"))
        .expect("sweep argv")
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(arg_after(&argv, "--model").as_deref(), Some("haiku"));
    let denied = arg_after(&argv, "--disallowedTools").expect("denied tools");
    let denied: Vec<&str> = denied.split(',').collect();
    for tool in [
        "Edit",
        "Write",
        "NotebookEdit",
        "Bash",
        "Agent",
        "Task",
        "SendMessage",
        "AskUserQuestion",
        "WebFetch",
        "WebSearch",
        "Read",
        "Grep",
        "Glob",
        "LS",
        // The user's own podium bridge, as a server and tool by tool.
        "mcp__podium",
        "mcp__podium__spawn_agent",
        "mcp__podium__stop_process",
    ] {
        assert!(denied.contains(&tool), "{tool} not denied: {denied:?}");
    }
    assert!(!argv.iter().any(|a| a == "--mcp-config"), "{argv:?}");
    assert!(!argv.iter().any(|a| a == "--strict-mcp-config"), "{argv:?}");
    // Only the user's own settings, plus a deny on Podium's MCP config dir.
    assert_eq!(
        arg_after(&argv, "--setting-sources").as_deref(),
        Some("user")
    );
    let settings: serde_json::Value =
        serde_json::from_str(&arg_after(&argv, "--settings").expect("settings")).expect("json");
    let rule = settings
        .pointer("/permissions/deny/0")
        .and_then(|r| r.as_str());
    let rule = rule.expect("a deny rule");
    assert!(
        rule.starts_with("Read(//") && rule.ends_with("/mcp/**)"),
        "{rule}"
    );
    // In an empty directory of its own, not the app data dir.
    assert!(dir.path().join("sweep-workspace").is_dir());

    // The assistant never started, nothing reached the panel, nothing filed.
    assert!(
        !dir.path().join("stdin.jsonl").exists(),
        "a quiet sweep reached the assistant"
    );
    let mut sweeping = Vec::new();
    while let Ok(event) = rx.try_recv() {
        match event {
            // The bot's pose: start and end, nothing for the chat.
            PodiumEvent::AssistantEvent {
                event: AssistantEvent::Sweeping { active },
            } => sweeping.push(active),
            event => assert!(
                !matches!(event, PodiumEvent::AssistantEvent { .. }),
                "{event:?}"
            ),
        }
    }
    // Each sweep announces its start, then its end, never overlapping.
    assert!(sweeping.starts_with(&[true, false]), "{sweeping:?}");
    assert!(
        sweeping.iter().enumerate().all(|(i, a)| *a == (i % 2 == 0)),
        "{sweeping:?}"
    );
    assert!(orch.assistant_transcript().is_empty());
    assert!(orch.assistant_responses().is_empty());
    orch.shutdown().await;
}

/// Shell for `sweep_fake`: answer sweep number `$k` (counted over all
/// sessions) with `reply-$k.jsonl` once the test has written it.
const SWEEP_ANSWERS_FROM_FILES: &str = r#"k=$(wc -l < "$dir/sweep-stdin.jsonl" | tr -d ' ')
      while [ ! -f "$dir/reply-$k.jsonl" ]; do sleep 0.02; done
      cat "$dir/reply-$k.jsonl""#;

/// Answer sweep `k` with `answer` (the sweep model's closing text), then
/// wait until it has been handed off: the next sweep has started, which it
/// only does once this one's items are filed.
async fn sweep_answers(dir: &Path, k: usize, answer: &str) {
    let line = serde_json::json!({
        "type": "result", "subtype": "success", "is_error": false, "result": answer,
    });
    let tmp = dir.join("reply.tmp");
    std::fs::write(&tmp, format!("{line}\n")).expect("write reply");
    std::fs::rename(&tmp, dir.join(format!("reply-{k}.jsonl"))).expect("place reply");
    recorded_lines(dir, "sweep-stdin.jsonl", k + 1).await;
}

/// The sweep's JSON answer listing one waiting Slack DM per `(sender,
/// conversation, newest)`.
fn waiting_dms(entries: &[(&str, &str, chrono::DateTime<chrono::Utc>)]) -> String {
    let messages: Vec<serde_json::Value> = entries
        .iter()
        .map(|(sender, conversation, newest)| {
            serde_json::json!({
                "source": "slack",
                "conversation": conversation,
                "thread": conversation,
                "sender": sender,
                "place": "Slack, direct message",
                "newest": newest.to_rfc3339(),
                "text": "Can you approve the deploy?",
            })
        })
        .collect();
    serde_json::json!({ "messages": messages }).to_string()
}

#[tokio::test]
async fn waiting_messages_become_responses_items_that_follow_the_sweep() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = Arc::new(setup_in(dir.path(), &sweep_fake(SWEEP_ANSWERS_FROM_FILES)));
    slack_every_tick(&orch);
    podium_core::proactivity::spawn(&orch, fast_polling());
    let now = chrono::Utc::now();
    let asked = now - chrono::Duration::hours(1);
    let stale = now - chrono::Duration::days(3);
    let ada = [("Ada", "D0FAKE1", asked), ("Linus", "D0FAKE2", stale)];

    // A new message: one item, with who and where. The stale one is cut off.
    sweep_answers(dir.path(), 1, &waiting_dms(&ada)).await;
    let items = orch.assistant_responses();
    assert_eq!(items.len(), 1, "{items:?}");
    let item = &items[0];
    assert_eq!(item.key, "msg:slack:D0FAKE1:D0FAKE1");
    assert_eq!(item.kind, ResponseKind::NeedsYou);
    assert_eq!(item.reason, ResponseReason::Message);
    assert_eq!(item.sender.as_deref(), Some("Ada"));
    assert_eq!(item.source.as_deref(), Some("Slack, direct message"));
    assert_eq!(item.text, "Can you approve the deploy?");
    let first = item.id;

    // The same answer again: unchanged, the very same item.
    sweep_answers(dir.path(), 2, &waiting_dms(&ada)).await;
    let items = orch.assistant_responses();
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0].id, first);

    // Dismissed, then the same message again: it stays dismissed.
    orch.dismiss_assistant_response(first).expect("dismiss");
    sweep_answers(dir.path(), 3, &waiting_dms(&ada)).await;
    assert!(orch.assistant_responses().is_empty());

    // A newer message in that conversation: back, open.
    let newer = [("Ada", "D0FAKE1", asked + chrono::Duration::minutes(10))];
    sweep_answers(dir.path(), 4, &waiting_dms(&newer)).await;
    let items = orch.assistant_responses();
    assert_eq!(items.len(), 1, "{items:?}");
    assert_ne!(items[0].id, first);
    let back = items[0].id;

    // An answer that cannot be read touches nothing and says nothing.
    sweep_answers(dir.path(), 5, "Slack is unreachable (not signed in).").await;
    let items = orch.assistant_responses();
    assert_eq!(items.iter().map(|i| i.id).collect::<Vec<_>>(), [back]);

    // Replied to: gone.
    sweep_answers(dir.path(), 6, r#"{"messages":[]}"#).await;
    assert!(orch.assistant_responses().is_empty());

    // None of it reached the chat.
    assert!(!dir.path().join("stdin.jsonl").exists());
    assert!(orch.assistant_transcript().is_empty());
    orch.shutdown().await;
}

#[tokio::test]
async fn a_narrowed_scope_reaches_the_sweep_and_drops_what_it_no_longer_reports() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = Arc::new(setup_in(dir.path(), &sweep_fake(SWEEP_ANSWERS_FROM_FILES)));
    slack_every_tick(&orch);
    podium_core::proactivity::spawn(&orch, fast_polling());
    let asked = chrono::Utc::now() - chrono::Duration::hours(1);
    let ada = waiting_dms(&[("Ada", "D0FAKE1", asked)]);
    sweep_answers(dir.path(), 1, &ada).await;
    assert_eq!(orch.assistant_responses().len(), 1);

    let mut polling = orch.assistant_polling();
    polling.scope.slack_people.clear();
    polling.scope.slack_channels = listed("C0FAKE");
    orch.set_assistant_polling(polling).expect("set scope");
    // Sweep 2 was already on its way; sweep 3 carries the scope.
    sweep_answers(dir.path(), 2, &ada).await;
    let turns = recorded_lines(dir.path(), "sweep-stdin.jsonl", 3).await;
    assert!(
        turn_text(&turns[2]).contains("look only at the channels C0FAKE;"),
        "{turns:?}"
    );
    sweep_answers(dir.path(), 3, r#"{"messages":[]}"#).await;
    assert!(orch.assistant_responses().is_empty());
    orch.shutdown().await;
}

#[tokio::test]
async fn switching_every_source_off_clears_the_message_items() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = Arc::new(setup_in(dir.path(), &sweep_fake(SWEEP_ANSWERS_FROM_FILES)));
    slack_every_tick(&orch);
    podium_core::proactivity::spawn(&orch, fast_polling());
    let asked = chrono::Utc::now() - chrono::Duration::hours(1);
    sweep_answers(dir.path(), 1, &waiting_dms(&[("Ada", "D0FAKE1", asked)])).await;
    assert_eq!(orch.assistant_responses().len(), 1);

    // Nothing left listed.
    let mut polling = orch.assistant_polling();
    polling.scope = SweepScope::default();
    orch.set_assistant_polling(polling).expect("all off");
    timeout(TEST_TIMEOUT, async {
        while !orch.assistant_responses().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the items leave");
    orch.shutdown().await;
}

/// Sweep settings for a fake CLI in `dir`, with `turn_timeout`.
fn sweep_config(dir: &Path, turn_timeout: Duration) -> SweepConfig {
    SweepConfig {
        command: dir.join("fake-claude").to_string_lossy().into_owned(),
        cwd: Some(dir.join("sweep-workspace")),
        mcp_dir: Some(dir.join("mcp")),
        turn_timeout,
    }
}

#[tokio::test]
async fn a_hung_sweep_is_killed_and_the_next_one_runs() {
    let dir = tempfile::tempdir().expect("tempdir");
    let found = sweep_says(
        r#"{\"messages\":[{\"source\":\"teams\",\"conversation\":\"19:fake\",\"sender\":\"Grace\",\"place\":\"Teams, chat\",\"newest\":\"NEWEST\",\"text\":\"Q3 numbers?\"}]}"#,
    )
    .replace(
        "NEWEST",
        &(chrono::Utc::now() - chrono::Duration::hours(1)).to_rfc3339(),
    );
    // The first spawn hangs: told by the spawn count, so a timeout that beats
    // a slow login shell cannot make the second spawn hang too.
    let orch = Arc::new(setup_in(
        dir.path(),
        &sweep_fake(&format!(
            "spawns=$(wc -l < \"$dir/sweep-spawns.txt\" | tr -d ' ')\n      \
             if [ \"$spawns\" = 1 ]; then\n      sleep 30\n      else\n      {found}\n      fi"
        )),
    ));
    orch.configure_sweep(sweep_config(dir.path(), Duration::from_secs(2)));
    orch.set_assistant_polling(AssistantPolling {
        interval_minutes: 1,
        scope: SweepScope {
            teams: listed("Grace"),
            ..Default::default()
        },
    })
    .expect("set polling");
    podium_core::proactivity::spawn(&orch, fast_polling());

    // The first session hangs past the timeout and is killed; the next sweep
    // starts fresh and files what it found.
    let item = timeout(TEST_TIMEOUT, async {
        loop {
            if let Some(item) = orch.assistant_responses().into_iter().next() {
                return item;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the second sweep files its message");
    assert_eq!(item.key, "msg:teams:19:fake:19:fake");
    assert_eq!(item.sender.as_deref(), Some("Grace"));
    let spawns = recorded_lines(dir.path(), "sweep-spawns.txt", 2).await;
    assert!(spawns.iter().all(|s| s == "-"), "{spawns:?}");
    orch.shutdown().await;
}

#[tokio::test]
async fn shutting_down_during_a_sweep_kills_it_and_forwards_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    // A turn that never answers; `exec` so the recorded pid is the one killed.
    let orch = Arc::new(setup_in(
        dir.path(),
        &sweep_fake("echo $$ > \"$dir/sweep-pid\"\n      exec sleep 30"),
    ));
    let mut rx = orch.subscribe_events();
    slack_every_tick(&orch);
    podium_core::proactivity::spawn(&orch, fast_polling());

    // The turn is running: it has been written and the child is busy with it.
    recorded_lines(dir.path(), "sweep-stdin.jsonl", 1).await;
    let pid = timeout(TEST_TIMEOUT, async {
        loop {
            if let Ok(pid) = std::fs::read_to_string(dir.path().join("sweep-pid")) {
                if !pid.trim().is_empty() {
                    return pid.trim().to_string();
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the fake sweep records its pid");
    let alive = |pid: &str| {
        std::process::Command::new("kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    };
    assert!(alive(&pid), "the sweep child is not running");

    // Shutdown wakes the turn at once rather than at its (5 minute) timeout.
    timeout(TEST_TIMEOUT, orch.shutdown())
        .await
        .expect("shutdown returns while a sweep turn runs");
    timeout(TEST_TIMEOUT, async {
        while alive(&pid) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the sweep child is killed");

    // Nothing was forwarded: no assistant session, turn, event or row, and
    // no failure notice for a sweep that was merely cut short.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!dir.path().join("stdin.jsonl").exists());
    let mut sweeping = Vec::new();
    while let Ok(event) = rx.try_recv() {
        match event {
            // The bot's pose: start and end, nothing for the chat.
            PodiumEvent::AssistantEvent {
                event: AssistantEvent::Sweeping { active },
            } => sweeping.push(active),
            event => assert!(
                !matches!(event, PodiumEvent::AssistantEvent { .. }),
                "{event:?}"
            ),
        }
    }
    // Each sweep announces its start, then its end, never overlapping.
    assert!(sweeping.starts_with(&[true, false]), "{sweeping:?}");
    assert!(
        sweeping.iter().enumerate().all(|(i, a)| *a == (i % 2 == 0)),
        "{sweeping:?}"
    );
    assert!(orch.assistant_transcript().is_empty());
}

#[tokio::test]
async fn a_sweep_notice_handed_over_after_shutdown_starts_no_assistant_session() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = Arc::new(setup_in(
        dir.path(),
        &sweep_fake(&sweep_says(NOTHING_WAITING)),
    ));
    orch.shutdown().await;

    // A sweep that finished in the window around shutdown.
    orch.assistant_poll("[Podium] The routine check of Slack is not working.".to_string())
        .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!dir.path().join("stdin.jsonl").exists());
    assert!(orch.assistant_transcript().is_empty());
}

#[tokio::test]
async fn a_sweep_that_keeps_failing_tells_the_assistant_once() {
    let dir = tempfile::tempdir().expect("tempdir");
    // The CLI is there but dies at once, every time (logged out, say).
    let orch = Arc::new(setup_in(dir.path(), &sweep_fake_with("exit 0", "exit 0")));
    let mut rx = orch.subscribe_events();
    slack_every_tick(&orch);
    podium_core::proactivity::spawn(&orch, fast_polling());

    let notice = next_notice(&mut rx).await;
    assert!(
        notice.starts_with("[Podium] The routine check of Slack is not working"),
        "{notice}"
    );
    // Many more failed sweeps follow, and none of them says it again.
    recorded_lines(dir.path(), "sweep-spawns.txt", 8).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let turns = recorded_lines(dir.path(), "stdin.jsonl", 1).await;
    assert_eq!(turns.len(), 1, "{turns:?}");
    orch.shutdown().await;
}

#[tokio::test]
async fn the_external_sweep_stays_off_without_a_source() {
    // Nothing listed: nothing to look at, so nothing to ask.
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = Arc::new(setup_in(dir.path(), ARGV_RECORDING_CLAUDE));
    orch.set_assistant_polling(AssistantPolling {
        interval_minutes: 1,
        scope: Default::default(),
    })
    .expect("set polling");
    podium_core::proactivity::spawn(&orch, fast_polling());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !dir.path().join("argv.txt").exists(),
        "swept with no source enabled"
    );
    orch.shutdown().await;
}

#[tokio::test]
async fn the_external_sweep_runs_with_desktop_notifications_off() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = Arc::new(setup_in(
        dir.path(),
        &sweep_fake(&sweep_says(NOTHING_WAITING)),
    ));
    // `proactive` only gates desktop notifications now.
    orch.set_assistant_proactivity(false).expect("switch off");
    slack_every_tick(&orch);
    podium_core::proactivity::spawn(&orch, fast_polling());
    recorded_lines(dir.path(), "sweep-stdin.jsonl", 1).await;
    orch.shutdown().await;
}

#[tokio::test]
async fn a_zero_interval_turns_the_external_sweep_off() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = Arc::new(setup_in(dir.path(), ARGV_RECORDING_CLAUDE));
    orch.set_assistant_polling(AssistantPolling {
        interval_minutes: 0,
        scope: SweepScope {
            slack_people: listed("Ada"),
            ..Default::default()
        },
    })
    .expect("set polling");
    podium_core::proactivity::spawn(&orch, fast_polling());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !dir.path().join("argv.txt").exists(),
        "swept with the interval set to 0"
    );
    orch.shutdown().await;
}

#[tokio::test]
async fn a_reply_to_a_responses_item_reaches_the_session_and_clears_the_item() {
    use podium_core::{ResponseId, ResponseKind};

    let (orch, dir) = setup(RECORDS_STDIN_CLAUDE);
    let item = orch
        .add_assistant_response(
            ResponseKind::NeedsYou,
            "Merge the PR now or wait for review?",
            None,
            None,
            None,
            Some("GitHub"),
        )
        .expect("add response")
        .expect("filed");

    // Refused before anything is sent: the item stays.
    let blank = orch.reply_assistant_response(item.id, "   ").await;
    assert!(
        matches!(blank, Err(CoreError::InvalidInput(_))),
        "{blank:?}"
    );
    let unknown = orch
        .reply_assistant_response(ResponseId::new(), "merge it")
        .await;
    assert!(
        matches!(unknown, Err(CoreError::ResponseNotFound)),
        "{unknown:?}"
    );
    assert_eq!(orch.assistant_responses().len(), 1);

    let delivered = orch
        .reply_assistant_response(item.id, "merge it")
        .await
        .expect("reply");
    assert!(delivered, "an idle session takes the reply straight away");
    assert!(orch.assistant_responses().is_empty());

    let lines = recorded_stdin(dir.path(), 1).await;
    assert_eq!(
        lines[0].pointer("/message/content/0/text").and_then(|t| t.as_str()),
        Some("[Reply to your Responses item — \"GitHub\": \"Merge the PR now or wait for review?\"]\n\nmerge it")
    );
    let first = &orch.assistant_transcript()[0];
    assert_eq!(first.role, TranscriptRole::Reply);
    assert_eq!(first.text, "GitHub\nmerge it");

    orch.shutdown().await;
}

#[tokio::test]
async fn a_reply_sent_behind_a_running_turn_queues_and_is_announced_as_a_reply() {
    use podium_core::ResponseKind;

    let (orch, _dir) = setup(ECHOING_CLAUDE);
    let mut rx = orch.subscribe_events();
    let item = orch
        .add_assistant_response(
            ResponseKind::NeedsYou,
            "CSV or XLSX for the export?",
            None,
            None,
            None,
            Some("GitHub"),
        )
        .expect("add response")
        .expect("filed");

    orch.assistant_send("first").await.expect("send first");
    let delivered = orch
        .reply_assistant_response(item.id, "XLSX")
        .await
        .expect("reply");
    assert!(
        !delivered,
        "the first turn is in flight, so the reply waits"
    );
    // Taken off the list at once — it is on its way — and a second submit
    // of the same reply finds nothing to send.
    assert!(orch.assistant_responses().is_empty());
    assert!(matches!(
        orch.reply_assistant_response(item.id, "XLSX").await,
        Err(CoreError::ResponseNotFound)
    ));

    collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    let turn2 = collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    assert!(
        turn2.contains(&AssistantEvent::QueueItemDelivered {
            text: "XLSX".to_string(),
            reply_to: Some("GitHub".to_string()),
        }),
        "{turn2:?}"
    );

    orch.shutdown().await;
}

#[tokio::test]
async fn every_change_to_the_responses_list_publishes_a_snapshot() {
    use podium_core::ResponseKind;

    let (orch, _dir) = setup(ECHOING_CLAUDE);
    let mut rx = orch.subscribe_events();
    let is_snapshot = |e: &AssistantEvent| matches!(e, AssistantEvent::ResponsesChanged { .. });

    let item = orch
        .add_assistant_response(
            ResponseKind::Fyi,
            "Merged.",
            None,
            None,
            None,
            Some("GitHub"),
        )
        .expect("add response")
        .expect("filed");
    let added = collect_until(&mut rx, is_snapshot).await;
    assert!(
        matches!(added.last(), Some(AssistantEvent::ResponsesChanged { items }) if items.len() == 1)
    );

    orch.dismiss_assistant_response(item.id).expect("dismiss");
    let dismissed = collect_until(&mut rx, is_snapshot).await;
    assert!(
        matches!(dismissed.last(), Some(AssistantEvent::ResponsesChanged { items }) if items.is_empty())
    );

    orch.shutdown().await;
}

#[tokio::test]
async fn an_item_about_an_agent_that_is_gone_keeps_its_key_but_not_a_name() {
    use podium_core::ResponseKind;

    let (orch, _dir) = setup(ECHOING_CLAUDE);
    let gone = ProcessId::new();
    let item = orch
        .add_assistant_response(ResponseKind::Fyi, "Finished.", Some(gone), None, None, None)
        .expect("an exited agent is no reason to drop the item")
        .expect("filed");
    assert_eq!(item.agent, None);
    assert_eq!(item.process_id, Some(gone));

    // Still the supersede key: the next update about it replaces this one.
    orch.add_assistant_response(ResponseKind::Fyi, "Merged.", Some(gone), None, None, None)
        .expect("add response")
        .expect("filed");
    let texts: Vec<String> = orch
        .assistant_responses()
        .into_iter()
        .map(|i| i.text)
        .collect();
    assert_eq!(texts, vec!["Merged.".to_string()]);

    orch.shutdown().await;
}

#[tokio::test]
async fn an_item_whose_project_or_to_do_is_gone_is_kept_without_that_name() {
    use podium_core::{ProjectId, ResponseKind};

    let (orch, dir) = setup(ECHOING_CLAUDE);
    let project = orch
        .open_project(dir.path().to_path_buf())
        .await
        .expect("open project");
    let todo = orch
        .add_todo(project, "review the onboarding copy", None)
        .expect("add todo");
    orch.remove_todo(project, todo.id).expect("remove todo");

    let item = orch
        .add_assistant_response(
            ResponseKind::Fyi,
            "Done.",
            None,
            Some(project),
            Some(todo.id),
            None,
        )
        .expect("a removed to-do is no reason to drop the item")
        .expect("filed");
    assert_eq!(item.todo, None);
    assert_eq!(item.todo_id, Some(todo.id));
    assert!(item.project.is_some());

    let item = orch
        .add_assistant_response(
            ResponseKind::Fyi,
            "Done.",
            None,
            Some(ProjectId::new()),
            None,
            None,
        )
        .expect("a closed project is no reason to drop the item")
        .expect("filed");
    assert_eq!(item.project, None);

    orch.shutdown().await;
}

#[tokio::test]
async fn a_live_agents_own_project_wins_over_a_mismatched_project_id() {
    use podium_core::ResponseKind;

    let (orch, dir) = setup(ECHOING_CLAUDE);
    let agents_dir = dir.path().join("agents-project");
    let other_dir = dir.path().join("other-project");
    std::fs::create_dir_all(&agents_dir).expect("mkdir");
    std::fs::create_dir_all(&other_dir).expect("mkdir");
    let project = orch
        .open_project(agents_dir.clone())
        .await
        .expect("open project");
    let other = orch.open_project(other_dir).await.expect("open other");
    let agent = orch
        .add_process(project, agent_spec("sleep 30", &agents_dir))
        .await
        .expect("add agent");

    let item = orch
        .add_assistant_response(
            ResponseKind::Fyi,
            "Done.",
            Some(agent),
            Some(other),
            None,
            None,
        )
        .expect("add response")
        .expect("filed");
    assert_eq!(item.agent.as_deref(), Some("fix-login"));
    assert_eq!(item.project.as_deref(), Some("agents-project"));

    orch.shutdown().await;
}

#[tokio::test]
async fn a_withdrawn_waiting_reply_puts_its_item_back() {
    use podium_core::ResponseKind;

    let (orch, _dir) = setup(ECHOING_CLAUDE);
    let mut rx = orch.subscribe_events();
    let item = orch
        .add_assistant_response(
            ResponseKind::NeedsYou,
            "CSV or XLSX for the export?",
            None,
            None,
            None,
            Some("GitHub"),
        )
        .expect("add response")
        .expect("filed");

    orch.assistant_send("hang").await.expect("send first");
    assert!(!orch
        .reply_assistant_response(item.id, "XLSX")
        .await
        .expect("reply"));
    assert!(orch.assistant_responses().is_empty());

    let queued = collect_until(
        &mut rx,
        |e| matches!(e, AssistantEvent::QueueChanged { items } if !items.is_empty()),
    )
    .await;
    let Some(AssistantEvent::QueueChanged { items }) = queued.last() else {
        unreachable!()
    };
    orch.assistant_queue_remove(items[0].id)
        .await
        .expect("withdraw");
    assert_eq!(orch.assistant_responses(), vec![item]);

    orch.shutdown().await;
}

#[tokio::test]
async fn a_waiting_reply_lost_with_the_conversation_puts_its_item_back() {
    use podium_core::ResponseKind;

    let (orch, _dir) = setup(ECHOING_CLAUDE);
    let item = orch
        .add_assistant_response(
            ResponseKind::NeedsYou,
            "CSV or XLSX for the export?",
            None,
            None,
            None,
            Some("GitHub"),
        )
        .expect("add response")
        .expect("filed");

    orch.assistant_send("hang").await.expect("send first");
    assert!(!orch
        .reply_assistant_response(item.id, "XLSX")
        .await
        .expect("reply"));
    orch.assistant_new_conversation(false).await;
    assert_eq!(orch.assistant_responses(), vec![item]);

    orch.shutdown().await;
}

#[tokio::test]
async fn a_response_about_a_terminal_is_refused() {
    use podium_core::ResponseKind;

    let (orch, dir) = setup(ECHOING_CLAUDE);
    let project = orch
        .open_project(dir.path().to_path_buf())
        .await
        .expect("open project");
    let terminal = orch
        .add_process(
            project,
            ProcessSpec {
                kind: ProcessKind::Terminal,
                ..agent_spec("sleep 30", dir.path())
            },
        )
        .await
        .expect("add terminal");

    let refused =
        orch.add_assistant_response(ResponseKind::Fyi, "Done.", Some(terminal), None, None, None);
    assert!(
        matches!(refused, Err(CoreError::InvalidInput(_))),
        "{refused:?}"
    );
    assert!(orch.assistant_responses().is_empty());

    orch.shutdown().await;
}

// ---------------------------------------------------------------------------
// The assistant's own sub-agents, seen by the watcher
// ---------------------------------------------------------------------------

/// Sub-agent launches for the watcher tests: a task starting with "crash"
/// exits 3 at once, anything else sits silent — what a sub-agent waiting on
/// a question looks like.
struct ScriptedSubagents;

impl AgentAdapter for ScriptedSubagents {
    fn id(&self) -> &'static str {
        "scripted"
    }

    fn display_name(&self) -> &'static str {
        "Scripted"
    }

    fn binary(&self) -> &'static str {
        "scripted"
    }

    fn build_launch(&self, ctx: &AgentLaunchCtx) -> CoreResult<LaunchPlan> {
        let crash = ctx.prompt.is_some_and(|p| p.starts_with("crash"));
        Ok(LaunchPlan {
            command: if crash { "exit 3" } else { "sleep 30" }.to_string(),
            env: Vec::new(),
            restart: None,
        })
    }

    fn is_available(&self, _wsl: Option<&podium_core::platform::WslBackend>) -> bool {
        true
    }
}

/// An orchestrator whose assistant runs `script` and which can start
/// sub-agents on [`ScriptedSubagents`], with a live, idle conversation.
async fn subagent_setup(dir: &Path, script: &str) -> (Arc<Orchestrator>, Receiver<PodiumEvent>) {
    let orch = setup_in(dir, script)
        .with_adapters(AdapterRegistry::new(vec![Arc::new(ScriptedSubagents)]))
        .with_subagent_config(SubagentConfig {
            tick: Duration::from_millis(20),
            adapter_id: "scripted".to_string(),
            ..SubagentConfig::default()
        });
    // Only its presence matters here: nothing connects to it.
    orch.set_mcp_connect_info(McpConnectInfo {
        url: "http://127.0.0.1:1".to_string(),
        token: "t".to_string(),
        config_dir: dir.join("mcp"),
    });
    orch.set_assistant_workspace(dir.join("assistant-workspace"))
        .expect("assistant workspace");
    let orch = Arc::new(orch);
    let mut rx = orch.subscribe_events();
    orch.assistant_send("hello").await.expect("send");
    collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    (orch, rx)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crashed_sub_agent_is_reported_once_and_as_a_sub_agent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (orch, mut rx) = subagent_setup(dir.path(), FAKE_CLAUDE).await;
    podium_core::proactivity::spawn(&orch, fast_proactivity());
    orch.spawn_subagent(SubagentKind::Full, "crash right away", None, None)
        .await
        .expect("spawn sub-agent");

    let notice = next_notice(&mut rx).await;
    assert!(notice.contains("Your sub-agent"), "{notice}");
    assert!(
        notice.contains("failed: it crashed (exit code 3)"),
        "{notice}"
    );
    // The watcher's "the agent … crashed" is for project agents only.
    let other = timeout(Duration::from_millis(400), async {
        loop {
            if let Ok(PodiumEvent::AssistantEvent {
                event: AssistantEvent::Notice { text },
            }) = rx.recv().await
            {
                return text;
            }
        }
    })
    .await;
    assert!(other.is_err(), "reported a second time: {other:?}");
    orch.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_sub_agent_result_reaches_list_subagents_whole_and_the_nudge_points_to_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (orch, mut rx) = subagent_setup(dir.path(), FAKE_CLAUDE).await;
    let id = orch
        .spawn_subagent(SubagentKind::Lookup, "long report", None, None)
        .await
        .expect("spawn sub-agent")
        .process_id;
    let long = format!("{}THE-END", "line of the report. ".repeat(500));
    orch.report_subagent_result(id, &long)
        .await
        .expect("report");

    // The row has all of it, the end included…
    let row = orch
        .list_subagents()
        .into_iter()
        .find(|s| s.id == id)
        .expect("row");
    assert_eq!(row.result.as_deref(), Some(long.as_str()));

    // …the nudge is clipped and says where the whole text is.
    let nudge = next_notice(&mut rx).await;
    assert!(!nudge.contains("THE-END"), "{nudge}");
    assert!(nudge.contains("list_subagents"), "{nudge}");
    assert!(nudge.contains(&id.to_string()), "{nudge}");
    orch.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kept_sub_agents_waiting_result_goes_to_the_new_conversation() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (orch, mut rx) = subagent_setup(dir.path(), HANGING_CLAUDE).await;
    let id = orch
        .spawn_subagent(
            SubagentKind::Lookup,
            "look it up",
            Some("lookup-one".to_string()),
            None,
        )
        .await
        .expect("spawn sub-agent")
        .process_id;
    // A turn that never ends, so the result has to wait in the queue.
    orch.assistant_send("hang on this one").await.expect("send");
    orch.report_subagent_result(id, "The thread is in #releases.")
        .await
        .expect("report");
    collect_until(&mut rx, |e| {
        matches!(e, AssistantEvent::QueueChanged { items }
            if items.iter().any(|i| i.text.contains("#releases")))
    })
    .await;

    // The user resets and keeps the sub-agents running: the result is owed
    // to the new conversation, not reported as undelivered.
    orch.assistant_new_conversation(false).await;
    let delivered = collect_until(
        &mut rx,
        |e| matches!(e, AssistantEvent::Notice { text } if text.contains("#releases")),
    )
    .await;
    assert!(
        !delivered.iter().any(|e| matches!(e,
            AssistantEvent::QueueNotice { text } if text.contains("#releases"))),
        "reported undelivered: {delivered:?}"
    );
    let transcript = orch.assistant_transcript();
    assert!(
        transcript
            .iter()
            .any(|e| e.role == TranscriptRole::Nudge && e.text.contains("lookup-one")),
        "{transcript:?}"
    );
    // …and nowhere reported as undelivered.
    assert!(!transcript
        .iter()
        .any(|e| e.role == TranscriptRole::Notice && e.text.contains("#releases")));
    orch.shutdown().await;
}

/// Records its own pid so a test can check the session process is gone.
const PID_CLAUDE: &str = r#"#!/bin/sh
echo $$ > "$(dirname "$0")/pid.txt"
echo '{"type":"system","subtype":"init","session_id":"fake-session"}'
while IFS= read -r _line; do
  echo '{"type":"assistant","message":{"content":[{"type":"text","text":"hi there"}]}}'
  echo '{"type":"result","subtype":"success","is_error":false,"result":"hi there"}'
done
"#;

fn pid_alive(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[tokio::test]
async fn turning_the_assistant_off_kills_the_session_and_refuses_input() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = Arc::new(setup_in(dir.path(), PID_CLAUDE));
    let mut rx = orch.subscribe_events();
    assert!(orch.assistant_enabled());

    orch.assistant_send("hello").await.expect("send");
    collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    let pid = timeout(TEST_TIMEOUT, async {
        loop {
            if let Ok(pid) = std::fs::read_to_string(dir.path().join("pid.txt")) {
                if !pid.trim().is_empty() {
                    return pid.trim().to_string();
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("pid");
    assert!(pid_alive(&pid));

    assert!(!orch.set_assistant_enabled(false).await.expect("off"));
    assert!(!orch.assistant_enabled());
    timeout(TEST_TIMEOUT, async {
        while pid_alive(&pid) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("session process gone");

    // The kill was deliberate: no `exited`, and the conversation stays.
    let quiet = timeout(Duration::from_millis(300), async {
        loop {
            if let Ok(PodiumEvent::AssistantEvent {
                event: AssistantEvent::Exited,
            }) = rx.recv().await
            {
                return;
            }
        }
    })
    .await;
    assert!(quiet.is_err(), "reported an exit for a deliberate kill");
    assert!(!orch.assistant_transcript().is_empty());

    // Input is refused, a nudge and a poll are dropped, no session starts.
    let _ = std::fs::remove_file(dir.path().join("pid.txt"));
    assert!(matches!(
        orch.assistant_send("again").await,
        Err(podium_core::CoreError::AssistantDisabled)
    ));
    orch.assistant_nudge("[Podium] something happened".to_string())
        .await;
    orch.assistant_poll("[Podium] sweep".to_string()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !dir.path().join("pid.txt").exists(),
        "a session was spawned while off"
    );

    // Back on: nothing spawns by itself, the next send works.
    assert!(orch.set_assistant_enabled(true).await.expect("on"));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!dir.path().join("pid.txt").exists());
    orch.assistant_send("welcome back").await.expect("send");
    collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    assert!(dir.path().join("pid.txt").exists());
    orch.shutdown().await;
}

#[tokio::test]
async fn the_watcher_stays_quiet_while_the_assistant_is_off() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = Arc::new(setup_in(dir.path(), PID_CLAUDE));
    let mut rx = orch.subscribe_events();
    orch.set_assistant_enabled(false).await.expect("off");
    podium_core::proactivity::spawn(&orch, fast_proactivity());

    let project = orch
        .open_project(dir.path().to_path_buf())
        .await
        .expect("open project");
    let agent = orch
        .add_process(project, agent_spec("exit 0", dir.path()))
        .await
        .expect("add agent");
    orch.start_process(agent).await.expect("start agent");

    let quiet = timeout(Duration::from_millis(400), async {
        loop {
            if let Ok(PodiumEvent::AssistantEvent {
                event: AssistantEvent::Notice { text },
            }) = rx.recv().await
            {
                return text;
            }
        }
    })
    .await;
    assert!(quiet.is_err(), "nudged while the assistant is off");
    assert!(!dir.path().join("pid.txt").exists());
    orch.shutdown().await;
}

#[tokio::test]
async fn concurrent_toggles_leave_the_setting_and_the_flag_in_agreement() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = Arc::new(setup_in(dir.path(), FAKE_CLAUDE));
    for _ in 0..20 {
        let off = tokio::spawn({
            let orch = orch.clone();
            async move { orch.set_assistant_enabled(false).await }
        });
        let on = tokio::spawn({
            let orch = orch.clone();
            async move { orch.set_assistant_enabled(true).await }
        });
        off.await.expect("join").expect("off");
        on.await.expect("join").expect("on");
        // The manager's flag is observable through the send gate.
        let stored = orch.assistant_enabled();
        let sent = orch.assistant_send("ping").await;
        assert_eq!(
            stored,
            !matches!(sent, Err(podium_core::CoreError::AssistantDisabled)),
            "setting and flag disagree"
        );
    }
    orch.shutdown().await;
}

/// Wait for `agent` to exit.
async fn wait_exit(rx: &mut Receiver<PodiumEvent>, agent: ProcessId) {
    timeout(TEST_TIMEOUT, async {
        loop {
            if let Ok(PodiumEvent::ProcessStatusChanged {
                process_id,
                status: ProcessStatus::Exited { .. },
                ..
            }) = rx.recv().await
            {
                if process_id == agent {
                    return;
                }
            }
        }
    })
    .await
    .expect("agent exited");
}

/// Podium's own Responses item about `agent`, if there is one.
fn agent_item(orch: &Orchestrator, agent: ProcessId) -> Option<ResponseItem> {
    orch.assistant_responses()
        .into_iter()
        .find(|i| i.key == format!("agent:{agent}"))
}

/// Wait until `agent`'s item is there (`Some`) or gone (`None`).
async fn until_item(orch: &Orchestrator, agent: ProcessId, there: bool) -> Option<ResponseItem> {
    timeout(TEST_TIMEOUT, async {
        loop {
            let item = agent_item(orch, agent);
            if item.is_some() == there {
                return item;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("agent item within timeout")
}

/// How many distinct items about `agent` the published snapshots carried: the
/// frontend notifies once per new item id, so this is the notification count.
fn published_agent_items(rx: &mut Receiver<PodiumEvent>, agent: ProcessId) -> usize {
    let mut ids = std::collections::HashSet::new();
    loop {
        match rx.try_recv() {
            Ok(PodiumEvent::AssistantEvent {
                event: AssistantEvent::ResponsesChanged { items },
            }) => ids.extend(
                items
                    .into_iter()
                    .filter(|i| i.key == format!("agent:{agent}"))
                    .map(|i| i.id),
            ),
            Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
            Err(_) => return ids.len(),
        }
    }
}

/// An agent running `command`, started with the watcher already listening.
async fn watched_agent(orch: &Arc<Orchestrator>, dir: &Path, command: &str) -> ProcessId {
    podium_core::proactivity::spawn(orch, fast_proactivity());
    let project = orch
        .open_project(dir.to_path_buf())
        .await
        .expect("open project");
    let agent = orch
        .add_process(project, agent_spec(command, dir))
        .await
        .expect("add agent");
    orch.start_process(agent).await.expect("start agent");
    agent
}

#[tokio::test]
async fn a_waiting_agent_is_one_question_item_until_it_stops_waiting() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = Arc::new(setup_in(dir.path(), FAKE_CLAUDE));
    let mut rx = orch.subscribe_events();
    // `cat` prints nothing until it is typed at: a silent, blocked agent.
    let agent = watched_agent(&orch, dir.path(), "cat").await;
    // Past the shell's own start-up output, which would end the wait.
    tokio::time::sleep(Duration::from_millis(300)).await;
    orch.report_agent_waiting(agent);

    let item = until_item(&orch, agent, true).await.expect("item");
    assert_eq!(item.reason, ResponseReason::Question);
    assert_eq!(item.kind, ResponseKind::NeedsYou);
    assert_eq!(item.agent.as_deref(), Some("fix-login"));
    assert!(item.fingerprint.starts_with("question:"), "{item:?}");

    // The same wait seen again, tick after tick: no second notification.
    tokio::time::sleep(Duration::from_millis(200)).await;
    orch.report_agent_waiting(agent);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(published_agent_items(&mut rx, agent), 1);
    assert_eq!(agent_item(&orch, agent).map(|i| i.id), Some(item.id));

    // Answered: output after the prompt ends the wait, and the item goes.
    orch.write_stdin(agent, b"yes\n").await.expect("type");
    until_item(&orch, agent, false).await;
    orch.shutdown().await;
}

#[tokio::test]
async fn a_waiting_agent_is_filed_with_proactivity_off() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = Arc::new(setup_in(dir.path(), FAKE_CLAUDE));
    // Off only silences desktop notifications: the list stays complete.
    orch.set_assistant_proactivity(false).expect("switch off");
    let agent = watched_agent(&orch, dir.path(), "cat").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    orch.report_agent_waiting(agent);

    let item = until_item(&orch, agent, true).await.expect("item");
    assert_eq!(item.reason, ResponseReason::Question);
    orch.shutdown().await;
}

#[tokio::test]
async fn the_agent_the_user_is_viewing_gets_no_question_item() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = Arc::new(setup_in(dir.path(), FAKE_CLAUDE));
    let agent = watched_agent(&orch, dir.path(), "cat").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    orch.set_viewing(Some(agent));
    orch.report_agent_waiting(agent);

    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(agent_item(&orch, agent).is_none());
    // They saw this question: leaving it does not file it after all.
    orch.set_viewing(None);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(agent_item(&orch, agent).is_none());
    orch.shutdown().await;
}

#[tokio::test]
async fn a_crash_is_an_item_until_the_agent_is_restarted() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = Arc::new(setup_in(dir.path(), FAKE_CLAUDE));
    // Crashes on its first run only, so the restart stays up.
    let agent = watched_agent(
        &orch,
        dir.path(),
        "if [ -f crashed-once ]; then sleep 30; else touch crashed-once; exit 3; fi",
    )
    .await;

    let item = until_item(&orch, agent, true).await.expect("item");
    assert_eq!(item.reason, ResponseReason::Crashed);
    assert!(item.fingerprint.starts_with("crashed:"), "{item:?}");
    assert!(item.text.contains("exit code 3"), "{item:?}");

    orch.start_process(agent).await.expect("restart agent");
    until_item(&orch, agent, false).await;
    orch.shutdown().await;
}

#[tokio::test]
async fn an_agent_stopped_on_request_gets_no_item() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = Arc::new(setup_in(dir.path(), FAKE_CLAUDE));
    let mut rx = orch.subscribe_events();
    let agent = watched_agent(&orch, dir.path(), "sleep 30").await;
    // `stop_process` is what the UI stop button, the MCP tool and
    // `respawn_agent` all end up in.
    orch.stop_process(agent).await.expect("stop agent");
    wait_exit(&mut rx, agent).await;

    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(agent_item(&orch, agent).is_none());
    orch.shutdown().await;
}

#[tokio::test]
async fn an_external_message_is_marked_and_gets_its_own_reply() {
    let (orch, dir) = setup(RECORDS_STDIN_CLAUDE);
    let mut rx = orch.subscribe_events();

    let reply = orch
        .message_assistant_externally("  what is open?  ", TEST_TIMEOUT)
        .await
        .expect("send");
    assert_eq!(reply.status, ExternalReplyStatus::Answered);
    assert_eq!(reply.reply.as_deref(), Some("ok"));

    // The panel hears of it, the transcript keeps it apart from the user's
    // own words, and the session is told where it came from.
    let events = collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    assert!(events.contains(&AssistantEvent::ExternalMessage {
        text: "what is open?".to_string()
    }));
    let rows = orch.assistant_transcript();
    assert_eq!(rows[0].role, TranscriptRole::External);
    assert_eq!(rows[0].text, "what is open?");
    let turn = turn_text(&recorded_stdin(dir.path(), 1).await[0].to_string());
    assert!(turn.starts_with("[Sent through an external app"), "{turn}");
    assert!(turn.ends_with("what is open?"), "{turn}");

    assert!(matches!(
        orch.message_assistant_externally("  ", TEST_TIMEOUT).await,
        Err(CoreError::InvalidInput(_))
    ));
    orch.shutdown().await;
}

#[tokio::test]
async fn a_queued_external_message_answers_with_its_own_turn() {
    let (orch, _dir) = setup(SPAWN_RECORDING_CLAUDE);
    orch.assistant_send("slow question from the user")
        .await
        .expect("send");
    let reply = orch
        .message_assistant_externally("second", TEST_TIMEOUT)
        .await
        .expect("send");
    let text = reply.reply.expect("answered");
    assert!(!text.contains("slow question"), "{text}");
    assert!(text.contains("second"), "{text}");
    orch.shutdown().await;
}

#[tokio::test]
async fn a_slow_external_message_reports_still_working_and_is_read_later() {
    let script = FAKE_CLAUDE.replace("read -r _line; do", "read -r _line; do sleep 1");
    let (orch, _dir) = setup(&script);
    let mut rx = orch.subscribe_events();
    let reply = orch
        .message_assistant_externally("take your time", Duration::from_millis(50))
        .await
        .expect("send");
    assert_eq!(reply.status, ExternalReplyStatus::StillWorking);
    assert_eq!(reply.reply, None);
    assert!(orch.external_assistant_view().await.working);

    collect_until(&mut rx, |e| matches!(e, AssistantEvent::TurnEnd { .. })).await;
    let view = orch.external_assistant_view().await;
    assert!(!view.working);
    // The tool row stays out: only what was said.
    let said: Vec<_> = view.messages.iter().map(|m| (m.role, &*m.text)).collect();
    assert_eq!(
        said,
        vec![
            (TranscriptRole::External, "take your time"),
            (TranscriptRole::Assistant, "hi there"),
        ]
    );
    orch.shutdown().await;
}

#[tokio::test]
async fn an_external_message_that_gets_no_answer_says_so_at_once() {
    // A failed turn.
    let (orch, _dir) = setup(ERRORS_ONCE_THEN_OK_CLAUDE);
    let reply = orch
        .message_assistant_externally("hello", TEST_TIMEOUT)
        .await
        .expect("send");
    assert_eq!(reply.status, ExternalReplyStatus::Failed);
    assert_eq!(reply.error.as_deref(), Some("error_max_turns"));
    let view = orch.external_assistant_view().await;
    assert_eq!(view.last_error.as_deref(), Some("error_max_turns"));
    orch.shutdown().await;

    // A session that dies under it.
    let (orch, _dir) = setup(DIES_MID_TURN_CLAUDE);
    let reply = orch
        .message_assistant_externally("hello", TEST_TIMEOUT)
        .await
        .expect("send");
    assert_eq!(reply.status, ExternalReplyStatus::Failed);
    orch.shutdown().await;

    // The user withdraws it while it waits.
    let (orch, _dir) = setup(HANGING_CLAUDE);
    orch.assistant_send("hang").await.expect("send");
    let mut rx = orch.subscribe_events();
    let (reply, ()) = tokio::join!(
        orch.message_assistant_externally("never mind", TEST_TIMEOUT),
        async {
            let queued = |e: &AssistantEvent| matches!(e, AssistantEvent::QueueChanged { items } if items.len() == 1);
            let events = collect_until(&mut rx, queued).await;
            let Some(AssistantEvent::QueueChanged { items }) = events.last() else {
                panic!("the message waits: {events:?}");
            };
            orch.assistant_queue_remove(items[0].id)
                .await
                .expect("withdraw");
        }
    );
    assert_eq!(reply.expect("send").status, ExternalReplyStatus::Failed);
    orch.shutdown().await;
}
