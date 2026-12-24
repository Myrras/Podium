//! Integration tests for the routine check of Slack and Teams, driven by a fake
//! `claude` binary: a script that speaks the same `stream-json` protocol as
//! the real CLI, so the whole spawn → ask → parse → jobs path runs for real
//! without needing Claude Code installed.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use podium_core::assistant::{AssistantEvent, AssistantPolling, SweepScope, SweepScopeEntry};
use podium_core::{
    AssistantConfig, CoreError, JobOrigin, JobState, Orchestrator, PodiumEvent, ProactivityConfig,
    ProcessId, ProcessKind, ProcessSpec, ProcessStatus, ResponseItem, ResponseKind, ResponseReason,
    RestartPolicy, SweepConfig,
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

/// A fake CLI for the external sweep. It records its argv (`sweep-argv.txt`),
/// its `--resume` id per spawn (`sweep-spawns.txt`, `-` when none) and every
/// turn (`sweep-stdin.jsonl`), then runs `sweep_turn` — shell code that sees
/// the turn number in `$n` — to answer. Files are replaced through a temp file
/// so a reader never sees half a line.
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

/// An orchestrator whose sweep runs `script`, in `dir`.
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

/// The value that follows `flag` in `args`, if the flag was passed.
fn arg_after(args: &[String], flag: &str) -> Option<String> {
    let at = args.iter().position(|a| a == flag)?;
    args.get(at + 1).cloned()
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
/// `poll_interval_minutes` is 2ms here, so the shortest interval is 10ms.
fn fast_polling() -> ProactivityConfig {
    ProactivityConfig {
        poll_unit: Duration::from_millis(2),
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

// -- the external sweep (slow lane) and its silence contract ------------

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

    let mut sweeping = Vec::new();
    while let Ok(event) = rx.try_recv() {
        match event {
            // The bot's pose: start and end.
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
/// conversation, time)`.
fn waiting_dms(entries: &[(&str, &str, chrono::DateTime<chrono::Utc>)]) -> String {
    let messages: Vec<serde_json::Value> = entries
        .iter()
        .map(|(sender, conversation, at)| {
            serde_json::json!({
                "source": "slack",
                "conversation": conversation,
                "thread": conversation,
                "text": "Approve the deploy",
                "waiting": [{
                    "id": at.timestamp().to_string(),
                    "at": at.to_rfc3339(),
                    "sender_id": format!("U-{sender}"),
                    "sender": sender,
                    "text": "Can you approve the deploy?",
                }],
            })
        })
        .collect();
    serde_json::json!({ "messages": messages }).to_string()
}

#[tokio::test]
async fn waiting_messages_become_jobs_that_follow_the_sweep() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = Arc::new(setup_in(dir.path(), &sweep_fake(SWEEP_ANSWERS_FROM_FILES)));
    slack_every_tick(&orch);
    podium_core::proactivity::spawn(&orch, fast_polling());
    let now = chrono::Utc::now();
    let asked = now - chrono::Duration::hours(1);
    let stale = now - chrono::Duration::days(3);
    let ada = [("Ada", "D0FAKE1", asked), ("Linus", "D0FAKE2", stale)];

    // A new message: one job. The stale one is cut off.
    sweep_answers(dir.path(), 1, &waiting_dms(&ada)).await;
    let jobs = orch.jobs_list();
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert_eq!(jobs[0].title, "Approve the deploy");
    assert!(
        matches!(&jobs[0].origin, JobOrigin::Colleague { name, source, .. }
            if name == "Ada" && source == "Slack"),
        "{jobs:?}"
    );

    // The same answer again, and one that cannot be read: nothing changes.
    sweep_answers(dir.path(), 2, &waiting_dms(&ada)).await;
    sweep_answers(dir.path(), 3, "Slack is unreachable (not signed in).").await;
    assert_eq!(orch.jobs_list(), jobs);

    // Replied to: done.
    sweep_answers(dir.path(), 4, r#"{"messages":[]}"#).await;
    assert_eq!(orch.jobs_list()[0].state, JobState::Done);

    assert!(orch.assistant_responses().is_empty());
    orch.shutdown().await;
}

#[tokio::test]
async fn a_narrowed_scope_reaches_the_sweep_and_answers_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = Arc::new(setup_in(dir.path(), &sweep_fake(SWEEP_ANSWERS_FROM_FILES)));
    slack_every_tick(&orch);
    podium_core::proactivity::spawn(&orch, fast_polling());
    let asked = chrono::Utc::now() - chrono::Duration::hours(1);
    let ada = waiting_dms(&[("Ada", "D0FAKE1", asked)]);
    sweep_answers(dir.path(), 1, &ada).await;
    let jobs = orch.jobs_list();
    assert_eq!(jobs.len(), 1);

    let mut polling = orch.assistant_polling();
    polling.scope.slack_people.clear();
    polling.scope.slack_channels = listed("C0FAKE");
    orch.set_assistant_polling(polling).expect("set scope");
    // Sweep 2 was already on its way, so what it misses says nothing; sweep 3
    // carries the scope, and does not look at Ada.
    sweep_answers(dir.path(), 2, r#"{"messages":[]}"#).await;
    let turns = recorded_lines(dir.path(), "sweep-stdin.jsonl", 3).await;
    assert!(
        turn_text(&turns[2]).contains("look only at the channels C0FAKE;"),
        "{turns:?}"
    );
    sweep_answers(dir.path(), 3, r#"{"messages":[]}"#).await;
    assert_eq!(orch.jobs_list(), jobs);
    orch.shutdown().await;
}

#[tokio::test]
async fn a_source_switched_off_during_the_sweep_brings_no_jobs() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = Arc::new(setup_in(dir.path(), &sweep_fake(SWEEP_ANSWERS_FROM_FILES)));
    slack_every_tick(&orch);
    podium_core::proactivity::spawn(&orch, fast_polling());
    recorded_lines(dir.path(), "sweep-stdin.jsonl", 1).await;
    let mut polling = orch.assistant_polling();
    polling.scope.slack_people.clear();
    polling.scope.teams = listed("Grace");
    orch.set_assistant_polling(polling).expect("set scope");
    let asked = chrono::Utc::now() - chrono::Duration::hours(1);
    sweep_answers(dir.path(), 1, &waiting_dms(&[("Ada", "D0FAKE1", asked)])).await;
    assert!(orch.jobs_list().is_empty());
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
        r#"{\"messages\":[{\"source\":\"teams\",\"conversation\":\"19:fake\",\"text\":\"Q3\",\"waiting\":[{\"id\":\"1\",\"at\":\"SENT\",\"sender_id\":\"U1\",\"sender\":\"Grace\",\"text\":\"Q3 numbers?\"}]}]}"#,
    )
    .replace(
        "SENT",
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
    // starts fresh and makes a job of what it found.
    let job = timeout(TEST_TIMEOUT, async {
        loop {
            if let Some(job) = orch.jobs_list().into_iter().next() {
                return job;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the second sweep makes its job");
    assert_eq!(job.title, "Q3");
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

    // Nothing was forwarded: no event, and no failure notice for a sweep that
    // was merely cut short.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut sweeping = Vec::new();
    while let Ok(event) = rx.try_recv() {
        match event {
            // The bot's pose: start and end.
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
}

#[tokio::test]
async fn a_sweep_that_keeps_failing_tells_the_user_once() {
    let dir = tempfile::tempdir().expect("tempdir");
    // The CLI is there but dies at once, every time (logged out, say).
    let orch = Arc::new(setup_in(dir.path(), &sweep_fake_with("exit 0", "exit 0")));
    let mut rx = orch.subscribe_events();
    slack_every_tick(&orch);
    podium_core::proactivity::spawn(&orch, fast_polling());

    let failed = |e: &AssistantEvent| matches!(e, AssistantEvent::SweepFailed { .. });
    let seen = collect_until(&mut rx, failed).await;
    let Some(AssistantEvent::SweepFailed { text }) = seen.last() else {
        panic!("{seen:?}");
    };
    assert!(text.starts_with("Slack is not being checked"), "{text}");
    // Many more failed sweeps follow, and none of them says it again.
    recorded_lines(dir.path(), "sweep-spawns.txt", 8).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    while let Ok(event) = rx.try_recv() {
        let again = matches!(&event, PodiumEvent::AssistantEvent { event } if failed(event));
        assert!(!again, "{event:?}");
    }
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
async fn every_change_to_the_responses_list_publishes_a_snapshot() {
    use podium_core::ResponseKind;

    let (orch, _dir) = setup(FAKE_CLAUDE);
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

    let (orch, _dir) = setup(FAKE_CLAUDE);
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

    let (orch, dir) = setup(FAKE_CLAUDE);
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

    let (orch, dir) = setup(FAKE_CLAUDE);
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
async fn a_response_about_a_terminal_is_refused() {
    use podium_core::ResponseKind;

    let (orch, dir) = setup(FAKE_CLAUDE);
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

#[tokio::test]
async fn the_watcher_stays_quiet_while_the_assistant_is_off() {
    let dir = tempfile::tempdir().expect("tempdir");
    let orch = Arc::new(setup_in(dir.path(), FAKE_CLAUDE));
    let mut rx = orch.subscribe_events();
    orch.set_assistant_enabled(false).expect("off");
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
                event: AssistantEvent::ResponsesChanged { items: text },
            }) = rx.recv().await
            {
                return text;
            }
        }
    })
    .await;
    assert!(quiet.is_err(), "nudged while the assistant is off");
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
