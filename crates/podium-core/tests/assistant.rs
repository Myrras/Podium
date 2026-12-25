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
    mcp::McpServer, AssistantConfig, JobOrigin, JobState, McpConnectInfo, Orchestrator,
    PodiumEvent, ProactivityConfig, ProcessKind, ProcessSpec, RestartPolicy, SweepConfig,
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
/// turn (`sweep-stdin.jsonl`), reads Slack and Teams once each, which gives what
/// is in `slack.txt`, then runs `sweep_turn` — shell code that sees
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
gate() {{ sed -n 's/.*"'$1'":"\([^"]*\)".*/\1/p' "$dir/mcp/sweep.json"; }}
read_source() {{
  call='{{"tool_name":"mcp__'$1'__read_messages","tool_use_id":"'$1'","input":{{}}}}'
  curl -s -o /dev/null -H "Authorization: $(gate Authorization)" -H 'Content-Type: application/json' \
    -d '{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"may_call","arguments":'"$call"'}}}}' "$(gate url)"
  text="Messages: $(cat "$dir/$1.txt" 2>/dev/null)"
  echo '{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"'$1'","content":"'"$text"'"}}]}}}}'
}}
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
  read_source slack
  read_source teams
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
    orch.set_mcp_connect_info(no_server(dir));
    orch
}

/// As [`setup_in`], with Podium's own server, so its gate lets the sweep read.
async fn gated(dir: &Path, script: &str) -> (Arc<Orchestrator>, McpServer) {
    let orch = Arc::new(setup_in(dir, script));
    let server = podium_core::mcp::start(Arc::clone(&orch), dir.join("mcp"));
    (orch, server.await.expect("server"))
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
    let (orch, _server) = gated(dir.path(), &sweep_fake(&sweep_says(NOTHING_WAITING))).await;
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
    // Every MCP call is put to Podium, which lets it read.
    assert_eq!(
        arg_after(&argv, "--permission-prompt-tool").as_deref(),
        Some("mcp__podium_gate__may_call")
    );
    assert_eq!(arg_after(&argv, "--tools").as_deref(), Some("ToolSearch"));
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
    let (orch, _server) = gated(dir.path(), &sweep_fake(SWEEP_ANSWERS_FROM_FILES)).await;
    slack_every_tick(&orch);
    podium_core::proactivity::spawn(&orch, fast_polling());
    let now = chrono::Utc::now();
    let asked = now - chrono::Duration::hours(1);
    let stale = now - chrono::Duration::days(3);
    let ada = [("Ada", "D0FAKE1", asked), ("Linus", "D0FAKE2", stale)];
    let slack = dir.path().join("slack.txt");
    let read = format!("D0FAKE1 {}", asked.timestamp());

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

    // Not listed, and not seen either.
    std::fs::write(&slack, "D0FAKE2 1700000000").expect("slack");
    sweep_answers(dir.path(), 4, r#"{"messages":[]}"#).await;
    assert_eq!(orch.jobs_list(), jobs);

    // Replied to: done.
    std::fs::write(&slack, read).expect("slack");
    // This one may have looked just before that.
    sweep_answers(dir.path(), 5, r#"{"messages":[]}"#).await;
    sweep_answers(dir.path(), 6, r#"{"messages":[]}"#).await;
    assert_eq!(orch.jobs_list()[0].state, JobState::Done);

    orch.shutdown().await;
}

#[tokio::test]
async fn a_narrowed_scope_reaches_the_sweep_and_answers_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (orch, _server) = gated(dir.path(), &sweep_fake(SWEEP_ANSWERS_FROM_FILES)).await;
    slack_every_tick(&orch);
    podium_core::proactivity::spawn(&orch, fast_polling());
    let asked = chrono::Utc::now() - chrono::Duration::hours(1);
    let ada = waiting_dms(&[("Ada", "D0FAKE1", asked)]);
    let read = format!("D0FAKE1 {}", asked.timestamp());
    std::fs::write(dir.path().join("slack.txt"), read).expect("slack");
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
    let (orch, _server) = gated(dir.path(), &sweep_fake(SWEEP_ANSWERS_FROM_FILES)).await;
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

/// Only its presence matters: nothing listens there.
fn no_server(dir: &Path) -> McpConnectInfo {
    std::fs::create_dir_all(dir.join("mcp")).expect("config dir");
    McpConnectInfo {
        url: "http://127.0.0.1:1".to_string(),
        token: "t".to_string(),
        config_dir: dir.join("mcp"),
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
    let (orch, server) = gated(
        dir.path(),
        &sweep_fake(&format!(
            "spawns=$(wc -l < \"$dir/sweep-spawns.txt\" | tr -d ' ')\n      \
             if [ \"$spawns\" = 1 ]; then\n      sleep 30\n      else\n      {found}\n      fi"
        )),
    )
    .await;
    let sweep = |turn_timeout: Duration| SweepConfig {
        command: dir
            .path()
            .join("fake-claude")
            .to_string_lossy()
            .into_owned(),
        cwd: Some(dir.path().join("sweep-workspace")),
        mcp: Some(McpConnectInfo {
            url: server.url().to_string(),
            token: server.token().to_string(),
            config_dir: dir.path().join("mcp"),
        }),
        turn_timeout,
    };
    orch.configure_sweep(sweep(Duration::from_secs(2)));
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
    // starts fresh and makes a job of what it found, however long that takes.
    recorded_lines(dir.path(), "sweep-spawns.txt", 1).await;
    orch.configure_sweep(sweep(TEST_TIMEOUT));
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

/// A server that is down, or a model that does not look: it says that nothing
/// waits, and that is no answer.
#[tokio::test]
async fn a_sweep_that_reads_nothing_is_a_failed_one() {
    for (unread, teams, says) in [
        ("slack", vec![], "Slack is not being checked"),
        ("teams", listed("Grace"), "Teams is not being checked"),
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let script = sweep_fake(&sweep_says(NOTHING_WAITING));
        let script = script.replace(&format!("read_source {unread}\n"), "\n");
        let (orch, _server) = gated(dir.path(), &script).await;
        let mut rx = orch.subscribe_events();
        orch.set_assistant_polling(AssistantPolling {
            interval_minutes: 1,
            scope: SweepScope {
                slack_people: listed("Ada"),
                teams,
                ..Default::default()
            },
        })
        .expect("set polling");
        podium_core::proactivity::spawn(&orch, fast_polling());
        let failed = |e: &AssistantEvent| matches!(e, AssistantEvent::SweepFailed { .. });
        let seen = collect_until(&mut rx, failed).await;
        let Some(AssistantEvent::SweepFailed { text }) = seen.last() else {
            panic!("{seen:?}");
        };
        assert!(text.starts_with(says), "{text}");
        orch.shutdown().await;
    }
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
    // `desktop_notifications` only gates desktop notifications.
    orch.set_desktop_notifications(false).expect("switch off");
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

// ---------------------------------------------------------------------------
// The assistant's own sub-agents, seen by the watcher
// ---------------------------------------------------------------------------
