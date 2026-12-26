//! What an agent's hooks report about the work running behind it.
//!
//! Podium adds six command hooks to a Claude Code agent's own `--settings`
//! ([`settings`]). Five hand their stdin JSON to Podium through the
//! filesystem: one file per event, written under a temp name and renamed
//! into the agent's own directory under `<mcp config dir>/hooks/` (0700,
//! files 0600), so the per-start wipe of that dir clears it too. No network,
//! no token. [`Store::counts`] drains those files on every activity poll.
//!
//! The other way round, `SessionStart` and `UserPromptSubmit` answer with
//! the session title Podium left in that dir ([`set_title`]): the only hook
//! events whose `sessionTitle` Claude Code applies (it ignores it from
//! `PostToolUse` and `Stop`).
//!
//! The events also name the Claude config dir the agent really uses
//! ([`Store::config_dir`]): a user's shell profile can set
//! `CLAUDE_CONFIG_DIR` per repo, so Podium's own guess may be wrong.
//!
//! Native Unix only: the hook is a POSIX `sh` line. Agents without hooks
//! (Windows, WSL, a user's own `--settings`, a lean sub-agent) are never
//! registered, so their counts stay `None`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use serde::Deserialize;

use crate::ids::ProcessId;

/// How many sub-agents and background shells an agent has running.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub subagents: u32,
    pub shells: u32,
}

/// Each hooked agent's event directory. Global because it is filled while
/// the launch is planned ([`settings`]), where no [`Store`] is in reach; ids
/// are unique, so orchestrators (and tests) never share an entry.
static WATCHED: LazyLock<Mutex<HashMap<ProcessId, PathBuf>>> = LazyLock::new(Mutex::default);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // Never panic on the poll thread: the data stays usable after a panic.
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn watched(id: ProcessId) -> Option<PathBuf> {
    lock(&WATCHED).get(&id).cloned()
}

/// The `"hooks"` settings for agent `id`, whose events land under
/// `config_dir/hooks/<id>/`; creates that dir and starts watching it.
/// `None` (no hooks) off Unix, or when the dir cannot be made.
pub(crate) fn settings(id: ProcessId, config_dir: &Path) -> Option<serde_json::Value> {
    if !cfg!(unix) {
        return None;
    }
    let dir = config_dir.join("hooks").join(id.to_string());
    if let Err(e) = private_dir(&dir) {
        tracing::warn!(error = %e, "agent hooks off: cannot create their directory");
        return None;
    }
    let command = hook_command(&dir)?;
    let shell_command = background_shell_command(&dir)?;
    let session_start = format!(
        "{}; {}; exit 0",
        save(&dir, "cat")?,
        print_title("SessionStart")
    );
    let prompt_submit = format!(
        "d={}; {}; exit 0",
        crate::platform::quote_posix(dir.to_str()?).ok()?,
        print_title("UserPromptSubmit")
    );
    lock(&WATCHED).insert(id, dir);
    let hook = |matcher: Option<&str>, command: &str| {
        let mut entry = serde_json::json!({
            "hooks": [{ "type": "command", "command": command }],
        });
        if let Some(m) = matcher {
            entry["matcher"] = m.into();
        }
        serde_json::json!([entry])
    };
    Some(serde_json::json!({
        // Fires at launch, so the config dir is known before the first turn.
        "SessionStart": hook(None, &session_start),
        // Reads nothing from its payload (the prompt), so saves nothing.
        "UserPromptSubmit": hook(None, &prompt_submit),
        "SubagentStart": hook(None, &command),
        "SubagentStop": hook(None, &command),
        "Stop": hook(None, &command),
        "PostToolUse": hook(Some("Bash"), &shell_command),
    }))
}

#[cfg(unix)]
fn private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
fn private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

/// A POSIX `sh` line saving its stdin as one new `<secs>-<pid>.json` in
/// `dir`: written under a dot-name, then renamed, so a reader never sees half
/// a file and two hooks never interleave. Recreates `dir` if [`Store`]
/// swept it. Prints nothing (hook stdout can be read as a reply) and always
/// exits 0. `None` if the path cannot be quoted.
fn hook_command(dir: &Path) -> Option<String> {
    Some(format!("{}; exit 0", save(dir, "cat")?))
}

/// [`hook_command`] for `PostToolUse`, which fires for every Bash call with
/// its full output: saves only a payload that starts a background shell
/// (carries `"backgroundTaskId"`), so foreground output never reaches disk.
fn background_shell_command(dir: &Path) -> Option<String> {
    let save = save(dir, "printf '%s' \"$p\"")?;
    Some(format!(
        "p=$(cat); case $p in *'\"backgroundTaskId\"'*) {save};; esac; exit 0"
    ))
}

/// Shell commands answering hook `event` with the session title in
/// `$d/title` (a JSON string, see [`set_title`]); print nothing without one.
fn print_title(event: &str) -> String {
    format!(
        "[ -f \"$d/title\" ] && printf '{{\"hookSpecificOutput\":{{\"hookEventName\":\"{event}\",\"sessionTitle\":%s}}}}' \"$(cat \"$d/title\")\""
    )
}

/// Have agent `id`'s hooks set its Claude Code session title to `title`, at
/// its next launch or prompt. A no-op for an agent without hooks. Written
/// under a temp name, then renamed, so a hook never reads half a title.
pub(crate) fn set_title(id: ProcessId, title: &str) {
    let Some(dir) = watched(id) else { return };
    let tmp = dir.join(".title.tmp");
    let written = private_dir(&dir)
        .and_then(|()| write_private(&tmp, &serde_json::Value::from(title).to_string()))
        .and_then(|()| std::fs::rename(&tmp, dir.join("title")));
    if let Err(e) = written {
        tracing::warn!(error = %e, "agent session title not handed to its hooks");
    }
}

#[cfg(unix)]
fn write_private(path: &Path, body: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?
        .write_all(body.as_bytes())
}

#[cfg(not(unix))]
fn write_private(path: &Path, body: &str) -> std::io::Result<()> {
    std::fs::write(path, body)
}

/// Shell commands writing `source`'s output to a new event file in `dir`.
fn save(dir: &Path, source: &str) -> Option<String> {
    let dir = crate::platform::quote_posix(dir.to_str()?).ok()?;
    Some(format!(
        "d={dir}; [ -d \"$d\" ] || mkdir -m 700 -p \"$d\"; t=\"$d/.$$.tmp\"; \
         (umask 077; {source} >\"$t\") && mv \"$t\" \"$d/$(date +%s)-$$.json\""
    ))
}

/// Polls an agent may miss in a row before [`Store`] takes it for gone and
/// removes its state and directory. Running agents are polled every round.
const STALE_ROUNDS: u64 = 60;

/// A pause between two [`Store::counts`] calls longer than this starts a new
/// poll round (the UI polls every agent at once, once per second).
const ROUND_GAP: Duration = Duration::from_millis(500);

/// The counts each agent's hooks last reported. The orchestrator holds one,
/// read by [`crate::Orchestrator::output_activity`] and reset on each start.
#[derive(Debug, Default)]
pub struct Store {
    inner: Mutex<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    agents: HashMap<ProcessId, Agent>,
    round: u64,
    last_call: Option<Instant>,
}

/// What one agent has running, by task id.
#[derive(Debug, Default)]
struct Agent {
    subagents: HashSet<String>,
    shells: HashSet<String>,
    /// The Claude config dir its events came from.
    config_dir: Option<PathBuf>,
    /// The folder its own session was in at its last turn's end.
    cwd: Option<PathBuf>,
    /// The poll round it was last asked about.
    round: u64,
}

impl Store {
    /// The counts for agent `id`, or `None` when it runs without Podium's
    /// hooks. Reads (and deletes) the events its hooks wrote since the last
    /// call, in order. Cheap enough for the once-a-second poll.
    ///
    /// Cleanup: an agent missing from [`STALE_ROUNDS`] poll rounds in a row
    /// (stopped or removed) loses its state and directory. Counted in rounds,
    /// not time, so a UI that paused polling sweeps nothing. Its hook
    /// recreates the directory if it runs again.
    pub fn counts(&self, id: ProcessId) -> Option<Counts> {
        let dir = watched(id)?;
        let mut inner = lock(&self.inner);
        let now = Instant::now();
        if inner
            .last_call
            .is_none_or(|at| now.duration_since(at) > ROUND_GAP)
        {
            inner.round += 1;
            let round = inner.round;
            inner.agents.retain(|other, agent| {
                if round - agent.round <= STALE_ROUNDS {
                    return true;
                }
                // The `WATCHED` entry stays: a restart reuses the launch
                // planned once at spawn, so nothing would register it again.
                if let Some(dir) = watched(*other) {
                    let _ = std::fs::remove_dir_all(dir);
                }
                false
            });
        }
        inner.last_call = Some(now);
        let round = inner.round;
        let agent = inner.agents.entry(id).or_default();
        agent.round = round;
        for event in drain(&dir) {
            agent.apply(event);
        }
        let n = |set: &HashSet<String>| u32::try_from(set.len()).unwrap_or(u32::MAX);
        Some(Counts {
            subagents: n(&agent.subagents),
            shells: n(&agent.shells),
        })
    }

    /// The Claude config dir agent `id` runs with, learned from its events'
    /// `transcript_path`; `None` until one arrived. Does not drain: call it
    /// after [`Self::counts`].
    pub fn config_dir(&self, id: ProcessId) -> Option<PathBuf> {
        lock(&self.inner).agents.get(&id)?.config_dir.clone()
    }

    /// The folder agent `id` was in when it started or last ended a turn, for
    /// instance the worktree it went to; `None` until an event said so. Does
    /// not drain, like [`Self::config_dir`].
    pub fn cwd(&self, id: ProcessId) -> Option<PathBuf> {
        lock(&self.inner).agents.get(&id)?.cwd.clone()
    }

    /// Start agent `id` over from zero: forget its counts and delete what is
    /// left in its directory. A stop kills the whole process group, which
    /// fires no `SubagentStop` or `Stop`, so a new run cannot trust them.
    /// Call it before the run spawns, so none of its own events are lost.
    pub fn reset(&self, id: ProcessId) {
        let mut inner = lock(&self.inner);
        inner.agents.remove(&id);
        let Some(dir) = watched(id) else { return };
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The events waiting in `dir`, oldest first, each file deleted once read.
/// Files that do not parse are dropped.
// shortcut: ordered by mtime, then name. Sound on APFS (ns timestamps); on a
// coarse-clock filesystem two hooks in one tick may swap. Upgrade with a
// sequence number if that shows.
fn drain(dir: &Path) -> Vec<Event> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            !name.starts_with('.') && name.ends_with(".json")
        })
        .map(|e| {
            let at = e.metadata().and_then(|m| m.modified());
            (at.unwrap_or(SystemTime::UNIX_EPOCH), e.path())
        })
        .collect();
    files.sort();
    files
        .into_iter()
        .filter_map(|(_, path)| {
            let raw = std::fs::read(&path).ok();
            let _ = std::fs::remove_file(&path);
            // Payloads hold prompts and model output: debug only.
            serde_json::from_slice(&raw?)
                .inspect_err(
                    |e| tracing::debug!(path = %path.display(), error = %e, "skipped hook event"),
                )
                .ok()
        })
        .collect()
}

/// The fields of a hook payload the counts need.
#[derive(Debug, Deserialize)]
struct Event {
    hook_event_name: String,
    agent_id: Option<String>,
    background_tasks: Option<Vec<Task>>,
    tool_response: Option<serde_json::Value>,
    /// `<config dir>/projects/<slug>/<session>.jsonl`, on every event.
    transcript_path: Option<PathBuf>,
    cwd: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
struct Task {
    #[serde(default)]
    id: String,
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    status: String,
}

impl Agent {
    fn apply(&mut self, event: Event) {
        // A relative path would make Podium look under its own cwd.
        let projects = event
            .transcript_path
            .as_deref()
            .filter(|p| p.is_absolute())
            .and_then(|p| p.parent()?.parent());
        if let Some(projects) = projects.filter(|p| p.file_name().is_some_and(|n| n == "projects"))
        {
            self.config_dir = projects.parent().map(Path::to_path_buf);
        }
        // Not from its sub-agents' events: those may be in a folder of their own.
        if matches!(event.hook_event_name.as_str(), "SessionStart" | "Stop") {
            if let Some(cwd) = event.cwd.filter(|cwd| cwd.is_absolute()) {
                self.cwd = Some(cwd);
            }
        }
        match event.hook_event_name.as_str() {
            "SubagentStart" => {
                self.subagents.extend(event.agent_id);
            }
            // Its `background_tasks` still lists itself as running: ignored.
            "SubagentStop" => {
                if let Some(id) = event.agent_id {
                    self.subagents.remove(&id);
                }
            }
            // A foreground Bash has no `backgroundTaskId`.
            "PostToolUse" => {
                let shell = event
                    .tool_response
                    .as_ref()
                    .and_then(|r| r.get("backgroundTaskId"))
                    .and_then(serde_json::Value::as_str);
                self.shells.extend(shell.map(str::to_string));
            }
            // The full list: also catches shells that exited, which fire no
            // event of their own.
            "Stop" => {
                if let Some(tasks) = event.background_tasks {
                    let running = |kind: &str| {
                        tasks
                            .iter()
                            .filter(|t| t.kind == kind && t.status == "running")
                            .map(|t| t.id.clone())
                            .collect()
                    };
                    self.shells = running("shell");
                    self.subagents = running("subagent");
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(json: serde_json::Value) -> Event {
        serde_json::from_value(json).expect("event")
    }

    fn start(id: &str) -> Event {
        event(serde_json::json!({
            "hook_event_name": "SubagentStart",
            "agent_id": id,
            "agent_type": "general-purpose",
        }))
    }

    fn stop_sub(id: &str) -> Event {
        event(serde_json::json!({
            "hook_event_name": "SubagentStop",
            "agent_id": id,
            "background_tasks": [
                { "id": id, "type": "subagent", "status": "running" },
            ],
        }))
    }

    fn bash(background: Option<&str>) -> Event {
        let mut response = serde_json::json!({ "stdout": "", "stderr": "" });
        if let Some(id) = background {
            response["backgroundTaskId"] = id.into();
        }
        event(serde_json::json!({
            "hook_event_name": "PostToolUse",
            "tool_name": "Bash",
            "tool_input": { "command": "sleep 25", "run_in_background": background.is_some() },
            "tool_response": response,
        }))
    }

    fn stop(tasks: serde_json::Value) -> Event {
        event(serde_json::json!({
            "hook_event_name": "Stop",
            "background_tasks": tasks,
        }))
    }

    fn counts(agent: &Agent) -> (usize, usize) {
        (agent.subagents.len(), agent.shells.len())
    }

    #[test]
    fn each_event_moves_the_counts() {
        let mut a = Agent::default();
        a.apply(start("sub-1"));
        a.apply(start("sub-2"));
        assert_eq!(counts(&a), (2, 0));
        a.apply(stop_sub("sub-1"));
        assert_eq!(counts(&a), (1, 0), "its own running entry is ignored");
        a.apply(bash(None));
        assert_eq!(counts(&a), (1, 0), "a foreground Bash is no shell");
        a.apply(bash(Some("shell-1")));
        assert_eq!(counts(&a), (1, 1));
        // An unknown event, or a stop of an agent never seen, changes nothing.
        a.apply(event(
            serde_json::json!({ "hook_event_name": "Notification" }),
        ));
        a.apply(stop_sub("sub-9"));
        assert_eq!(counts(&a), (1, 1));
    }

    #[test]
    fn stop_replaces_both_sets_with_what_still_runs() {
        let mut a = Agent::default();
        a.apply(start("sub-1"));
        a.apply(start("sub-2"));
        a.apply(bash(Some("shell-1")));
        a.apply(bash(Some("shell-2")));
        a.apply(stop(serde_json::json!([
            { "id": "shell-2", "type": "shell", "status": "running", "command": "sleep 25" },
            { "id": "shell-1", "type": "shell", "status": "completed" },
            { "id": "sub-2", "type": "subagent", "status": "running", "agent_type": "general-purpose" },
            { "id": "mon-1", "type": "monitor", "status": "running" },
        ])));
        assert_eq!(a.shells, HashSet::from(["shell-2".to_string()]));
        assert_eq!(a.subagents, HashSet::from(["sub-2".to_string()]));
        // An empty list clears; a Stop without one leaves the counts alone.
        a.apply(event(serde_json::json!({ "hook_event_name": "Stop" })));
        assert_eq!(counts(&a), (1, 1));
        a.apply(stop(serde_json::json!([])));
        assert_eq!(counts(&a), (0, 0));
    }

    #[test]
    fn a_realistic_turn_ends_at_zero() {
        let mut a = Agent::default();
        // A turn starts a background shell and a sub-agent; the shell exits
        // unseen, the sub-agent's stop comes after the main Stop.
        a.apply(bash(Some("shell-1")));
        a.apply(start("sub-1"));
        assert_eq!(counts(&a), (1, 1));
        a.apply(stop(serde_json::json!([
            { "id": "sub-1", "type": "subagent", "status": "running" },
        ])));
        assert_eq!(counts(&a), (1, 0));
        a.apply(stop_sub("sub-1"));
        assert_eq!(counts(&a), (0, 0));
    }

    #[test]
    fn the_settings_hook_six_events_with_quoted_commands() {
        let root = tempfile::tempdir().expect("tempdir");
        let config = root.path().join("it's mine");
        let id = ProcessId::new();
        let hooks = settings(id, &config);
        if cfg!(not(unix)) {
            assert!(hooks.is_none());
            return;
        }
        let hooks = hooks.expect("hooks on unix");
        let command = hooks["Stop"][0]["hooks"][0]["command"]
            .as_str()
            .expect("command")
            .to_string();
        let dir = config.join("hooks").join(id.to_string());
        let quoted = crate::platform::quote_posix(dir.to_str().unwrap()).unwrap();
        assert!(command.starts_with(&format!("d={quoted}; ")), "{command}");
        assert!(command.ends_with("exit 0"), "{command}");
        for name in ["SubagentStart", "SubagentStop", "Stop"] {
            assert_eq!(
                hooks[name],
                serde_json::json!([{ "hooks": [{ "type": "command", "command": command }] }]),
                "{name}"
            );
        }
        // Bash gets its own command, saving background starts only.
        let shell = hooks["PostToolUse"][0]["hooks"][0]["command"]
            .as_str()
            .expect("command");
        assert_eq!(
            hooks["PostToolUse"],
            serde_json::json!([{
                "matcher": "Bash",
                "hooks": [{ "type": "command", "command": shell }],
            }])
        );
        assert!(
            shell.starts_with("p=$(cat); case $p in *'\"backgroundTaskId\"'*) "),
            "{shell}"
        );
        assert!(shell.contains(&format!("d={quoted}; ")), "{shell}");
        assert!(shell.ends_with(";; esac; exit 0"), "{shell}");
        // The two that can set the session title also answer with it.
        for name in ["SessionStart", "UserPromptSubmit"] {
            let title = hooks[name][0]["hooks"][0]["command"]
                .as_str()
                .expect("command");
            assert!(title.contains(&format!("d={quoted}; ")), "{title}");
            assert!(title.contains(&print_title(name)), "{title}");
            assert!(title.ends_with("exit 0"), "{title}");
        }
        assert!(hooks["SessionStart"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap()
            .starts_with(command.trim_end_matches("; exit 0")));
        assert_eq!(hooks.as_object().unwrap().len(), 6);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }

    #[test]
    fn the_transcript_path_names_the_config_dir() {
        let session_start = |path: &Path| {
            event(serde_json::json!({
                "hook_event_name": "SessionStart",
                "source": "startup",
                "transcript_path": path,
            }))
        };
        let config_dir = |path: &Path| {
            let mut agent = Agent::default();
            agent.apply(session_start(path));
            agent.config_dir
        };
        // Absolute on every platform.
        let alt = std::env::temp_dir().join("fictitious-alt");
        assert_eq!(
            config_dir(&alt.join("projects/-p/0.jsonl")),
            Some(alt.clone())
        );
        assert_eq!(
            config_dir(&alt.join("elsewhere/-p/0.jsonl")),
            None,
            "not under projects/"
        );
        assert_eq!(
            config_dir(Path::new("projects/-p/0.jsonl")),
            None,
            "relative"
        );
    }

    #[test]
    fn the_folder_is_the_sessions_own() {
        let folder = std::env::temp_dir().join("fictitious-worktree");
        let mut agent = Agent::default();
        for (name, cwd, expected) in [
            ("Stop", folder.clone(), Some(&folder)),
            ("SubagentStop", std::env::temp_dir(), Some(&folder)),
            ("Stop", PathBuf::from("relative"), Some(&folder)),
        ] {
            agent.apply(event(
                serde_json::json!({ "hook_event_name": name, "cwd": cwd }),
            ));
            assert_eq!(agent.cwd.as_ref(), expected, "{name}");
        }
    }

    #[test]
    fn an_agent_without_hooks_has_no_counts() {
        assert_eq!(Store::default().counts(ProcessId::new()), None);
    }

    #[test]
    fn counts_drain_files_in_order_and_skip_junk() {
        let root = tempfile::tempdir().expect("tempdir");
        let id = ProcessId::new();
        let dir = root.path().join(id.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        lock(&WATCHED).insert(id, dir.clone());
        let store = Store::default();
        assert_eq!(store.counts(id), Some(Counts::default()));

        let base = SystemTime::now();
        let write = |name: &str, body: &str, secs: u64| {
            let path = dir.join(name);
            std::fs::write(&path, body).unwrap();
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(base + Duration::from_secs(secs)).unwrap();
        };
        // Named against their order: the mtime decides.
        write(
            "1-9.json",
            r#"{"hook_event_name":"SubagentStop","agent_id":"sub-1"}"#,
            2,
        );
        write(
            "2-8.json",
            r#"{"hook_event_name":"SubagentStart","agent_id":"sub-1"}"#,
            1,
        );
        write("3-7.json", "not json", 3);
        write(
            ".4-6.tmp",
            r#"{"hook_event_name":"SubagentStart","agent_id":"sub-2"}"#,
            4,
        );
        assert_eq!(store.counts(id), Some(Counts::default()));
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(
            left,
            vec![std::ffi::OsString::from(".4-6.tmp")],
            "a half-written file waits"
        );
    }

    #[test]
    fn a_missing_agent_is_swept_after_its_stale_rounds() {
        let root = tempfile::tempdir().expect("tempdir");
        let (gone, live) = (ProcessId::new(), ProcessId::new());
        for id in [gone, live] {
            let dir = root.path().join(id.to_string());
            std::fs::create_dir_all(&dir).unwrap();
            lock(&WATCHED).insert(id, dir);
        }
        let store = Store::default();
        let poll = |ids: &[ProcessId]| {
            // Each call after a long pause is its own round.
            lock(&store.inner).last_call = None;
            for id in ids {
                store.counts(*id);
            }
        };
        poll(&[gone, live]);
        for _ in 0..STALE_ROUNDS {
            poll(&[live]);
        }
        assert!(root.path().join(gone.to_string()).exists());
        poll(&[live]);
        assert!(!root.path().join(gone.to_string()).exists());
        assert!(!lock(&store.inner).agents.contains_key(&gone));
        assert!(root.path().join(live.to_string()).exists());
        // Its directory is gone, its registration is not: a restart reuses it.
        assert!(watched(gone).is_some());
    }

    #[test]
    fn reset_starts_a_run_from_zero() {
        let root = tempfile::tempdir().expect("tempdir");
        let id = ProcessId::new();
        let dir = root.path().join(id.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        lock(&WATCHED).insert(id, dir.clone());
        let store = Store::default();
        let write = |name: &str, body: &str| std::fs::write(dir.join(name), body).unwrap();

        // Stopped with two sub-agents running: no stop event ever came.
        write(
            "1-1.json",
            r#"{"hook_event_name":"SubagentStart","agent_id":"sub-1"}"#,
        );
        write(
            "1-2.json",
            r#"{"hook_event_name":"SubagentStart","agent_id":"sub-2"}"#,
        );
        let alt = root.path().join("alt");
        write(
            "1-3.json",
            &serde_json::json!({
                "hook_event_name": "SessionStart",
                "transcript_path": alt.join("projects/-p/0.jsonl"),
            })
            .to_string(),
        );
        assert_eq!(store.counts(id).unwrap().subagents, 2);
        assert_eq!(store.config_dir(id), Some(alt));
        // Left over from the killed run: an unread event and a half write.
        write(
            "2-1.json",
            r#"{"hook_event_name":"SubagentStart","agent_id":"sub-3"}"#,
        );
        write(".3.tmp", "{");

        store.reset(id);
        assert_eq!(store.config_dir(id), None);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        assert_eq!(store.counts(id), Some(Counts::default()));
        // Nothing to reset is no error.
        store.reset(ProcessId::new());
    }

    /// Runs hook `command` through `sh` with `payload` on stdin.
    #[cfg(unix)]
    fn run_hook(command: &str, payload: &serde_json::Value) {
        assert!(
            hook_output(command, payload).is_empty(),
            "a hook must print nothing"
        );
    }

    /// What hook `command` prints, run through `sh` with `payload` on stdin.
    #[cfg(unix)]
    fn hook_output(command: &str, payload: &serde_json::Value) -> Vec<u8> {
        use std::io::Write;
        let mut child = std::process::Command::new("sh")
            .args(["-c", command])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("sh");
        // A hook that does not need the payload may be gone before it is there.
        let mut stdin = child.stdin.take().unwrap();
        let _ = stdin.write_all(payload.to_string().as_bytes());
        drop(stdin);
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        out.stdout
    }

    #[cfg(unix)]
    #[test]
    fn the_title_hooks_answer_with_the_title_podium_left() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().expect("tempdir");
        let id = ProcessId::new();
        let hooks = settings(id, root.path()).expect("hooks");
        let command = |event: &str| {
            hooks[event][0]["hooks"][0]["command"]
                .as_str()
                .unwrap()
                .to_string()
        };
        let payload = |event: &str| serde_json::json!({ "hook_event_name": event, "prompt": "fictitious prompt" });
        // No title yet: the hooks keep quiet.
        run_hook(&command("UserPromptSubmit"), &payload("UserPromptSubmit"));
        run_hook(&command("SessionStart"), &payload("SessionStart"));

        // Quotes, a `%` and a `$(...)` reach Claude Code as plain text.
        let marker = root.path().join("injected");
        let title = &format!(
            r#"podium-3f2a1b0c it's "50%" $(touch {})"#,
            marker.display()
        );
        set_title(id, title);
        let dir = root.path().join("hooks").join(id.to_string());
        let mode = std::fs::metadata(dir.join("title"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        for event in ["UserPromptSubmit", "SessionStart"] {
            let out = hook_output(&command(event), &payload(event));
            let answer: serde_json::Value = serde_json::from_slice(&out).expect("JSON answer");
            assert_eq!(
                answer,
                serde_json::json!({
                    "hookSpecificOutput": { "hookEventName": event, "sessionTitle": title }
                })
            );
        }
        assert!(!marker.exists(), "the title ran as a command");
        // The prompt is never saved; the title is no event.
        let store = Store::default();
        store.counts(id);
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().into_string().unwrap())
            .collect();
        assert_eq!(left, ["title"]);
        // An agent without hooks has nowhere to put one.
        set_title(ProcessId::new(), title);
    }

    #[cfg(unix)]
    #[test]
    fn the_hook_commands_hand_their_stdin_to_counts() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().expect("tempdir");
        let id = ProcessId::new();
        let hooks = settings(id, root.path()).expect("hooks");
        let command = |event: &str| {
            hooks[event][0]["hooks"][0]["command"]
                .as_str()
                .unwrap()
                .to_string()
        };
        let dir = root.path().join("hooks").join(id.to_string());
        let files = || std::fs::read_dir(&dir).unwrap().flatten().count();
        let bash = |background: bool| {
            let mut response = serde_json::json!({ "stdout": "fictitious output\n" });
            if background {
                response["backgroundTaskId"] = "shell-1".into();
            }
            serde_json::json!({
                "hook_event_name": "PostToolUse",
                "tool_name": "Bash",
                "tool_input": { "command": "sleep 25", "run_in_background": background },
                "tool_response": response,
            })
        };

        // A foreground Bash call's output never reaches the disk.
        run_hook(&command("PostToolUse"), &bash(false));
        assert_eq!(files(), 0);

        run_hook(&command("PostToolUse"), &bash(true));
        let file = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .next()
            .expect("event file");
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        let store = Store::default();
        assert_eq!(
            store.counts(id),
            Some(Counts {
                subagents: 0,
                shells: 1
            })
        );
        assert_eq!(files(), 0, "drained");

        let start = serde_json::json!({
            "hook_event_name": "SubagentStart",
            "agent_id": "sub-1",
            "agent_type": "general-purpose",
        });
        run_hook(&command("SubagentStart"), &start);
        assert_eq!(
            store.counts(id),
            Some(Counts {
                subagents: 1,
                shells: 1
            })
        );
    }
}
