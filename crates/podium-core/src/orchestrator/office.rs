//! The Front office: agents on a job without a project. They are the
//! sub-agent machinery's processes ([`crate::subagent`]), so they share its
//! cap and its line, but they belong to their job: its thread hears from them,
//! and they come back on their CLI session.

use std::path::{Path, PathBuf};

use super::{Hub, Orchestrator, LOCK_POISONED};
use crate::agent::session_memory;
use crate::error::{CoreError, CoreResult};
use crate::ids::{JobId, ProcessId};
use crate::jobs::{defuse, Job, JobAgent};
use crate::process::ProcessStatus;
use crate::subagent::SubagentPhase;

/// The status line of a job whose agent has no slot yet.
pub(super) const WAITING_IN_LINE: &str = "Waiting in line: it starts when another agent is done";

/// Where an agent on a colleague's job runs, in the assistant's workspace: a
/// folder per job, since the others leave their work in the workspace itself.
/// It stays the same when the user allows changes, as the CLI finds a session
/// back by its folder.
// shortcut: nothing removes them, and they are as good as empty. Take one away
// with its job once agents that were allowed changes leave much behind.
pub(super) fn colleague_folder(workspace: &Path, job: JobId) -> PathBuf {
    workspace.join("colleagues").join(job.to_string())
}

/// What a helper starts with, besides its task.
pub struct OnJob {
    pub job: JobId,
    /// The CLI session to go on with; a new one when `None`.
    pub session: Option<String>,
    /// The colour it had; picked when `None`.
    pub color: Option<String>,
}

impl Orchestrator {
    /// Whether the agent in this process was started so that it can only read:
    /// it is on a colleague's job, also before the job names the process.
    pub(crate) fn only_reads(&self, id: ProcessId) -> bool {
        let inner = self.inner.lock().expect(LOCK_POISONED);
        inner.processes.get(&id).is_some_and(|p| p.only_reads)
    }

    /// Bring back the agent of a job without a project, on its CLI session and
    /// with its kind (so its rights), name and colour. It may have to wait in
    /// line. Returns its process, which the job then names: a new one, unless
    /// the agent was still there. It is told nothing; that is the caller's.
    ///
    /// [`CoreError::SessionNotFound`] when there is nothing to go on with, so
    /// the caller can start a fresh agent.
    pub(crate) async fn resume_office_agent(&self, job: &Job) -> CoreResult<ProcessId> {
        // As it is now, and with the notes that `job_get` leaves out.
        let job = self.jobs.get(job.summary.id)?;
        let id = job.summary.id;
        let (Some(agent), Some(kind)) = (job.summary.agent, job.dispatch.office) else {
            return Err(CoreError::SessionNotFound);
        };
        let earlier = self.settled_office_agent(id).await?;
        if let Some((process, true)) = earlier {
            return Ok(process);
        }
        let earlier = earlier.map(|(process, _)| process);
        let (session, wsl) = {
            let inner = self.inner.lock().expect(LOCK_POISONED);
            let session = match earlier.and_then(|p| inner.processes.get(&p)) {
                // Its own session follows a `/clear`, and one that crashed on
                // resuming would do so again.
                Some(p) => p
                    .session
                    .as_ref()
                    .filter(|s| !s.resume_failed)
                    .map(|s| s.id.clone()),
                None => agent.session_id,
            };
            let scope = inner.assistant_scope.as_ref();
            (session, scope.and_then(|s| s.wsl))
        };
        // The jobs file can be edited, and the id lands on a shell line.
        let session = session
            .filter(|s| session_memory::is_valid_session_id(s))
            .ok_or(CoreError::SessionNotFound)?;
        let adapter = &self.subagent_config.adapter_id;
        if !self.session_stored(adapter, &session, wsl).await {
            return Err(CoreError::SessionNotFound);
        }
        let on = OnJob {
            job: id,
            session: Some(session.clone()),
            color: agent.color.clone(),
        };
        let name = Some(agent.name.clone());
        let spawned = match self
            .start_subagent(kind, &defuse(&job.summary.title), name, on)
            .await
        {
            // Another call was first.
            Err(CoreError::ProcessAlreadyRunning) => {
                let inner = self.inner.lock().expect(LOCK_POISONED);
                let there = inner.subagents.on_job(id);
                return there.map(|(p, _)| p).ok_or(CoreError::ProcessNotFound);
            }
            spawned => spawned?,
        };
        let process = spawned.process_id;
        let linked = match spawned.state {
            SubagentPhase::Queued => self.job_set_status_line(id, WAITING_IN_LINE),
            _ => Ok(()),
        }
        .and_then(|()| {
            let agent = JobAgent {
                process_id: Some(process),
                session_id: Some(session),
                ..agent
            };
            self.job_set_agent(id, agent)
        });
        if let Err(e) = linked {
            let _ = self.stop_process(process).await;
            return Err(e);
        }
        self.hub().left_line(process);
        // One agent, one row: it took over from this one.
        if let Some(earlier) = earlier {
            let _ = self.remove_process_row(earlier);
        }
        Ok(process)
    }

    /// Whether `process` is an office agent that is done, stopped or crashed:
    /// also in the moment before it exits, when a message would be lost on it.
    pub(super) fn office_agent_ended(&self, process: ProcessId) -> bool {
        let inner = self.inner.lock().expect(LOCK_POISONED);
        let status = inner.processes.get(&process).map(|p| &p.status);
        let record = inner.subagents.get(&process);
        record.is_some_and(|r| {
            r.phase.is_ended()
                || !matches!(
                    status,
                    Some(ProcessStatus::Running { .. } | ProcessStatus::NotStarted)
                )
        })
    }

    /// The agent on job `id` as far as it is still listed, and whether it is
    /// there to work: running or waiting in line. One that ended, or is about
    /// to, is waited for until its process is gone, since two must never run
    /// on one session.
    async fn settled_office_agent(&self, id: JobId) -> CoreResult<Option<(ProcessId, bool)>> {
        let process = {
            let inner = self.inner.lock().expect(LOCK_POISONED);
            match inner.subagents.on_job(id) {
                Some((process, _)) => process,
                None => return Ok(None),
            }
        };
        if !self.office_agent_ended(process) {
            return Ok(Some((process, true)));
        }
        // Its result is in; do not sit out the grace it has to stop.
        let _ = super::request_stop(&self.inner, &self.events, process);
        match self.wait_until_stopped(process).await {
            Ok(()) | Err(CoreError::ProcessNotFound) => {}
            Err(e) => return Err(e),
        }
        // Before the driver gets to it, its slot would still count as taken.
        self.hub().on_exit(process).await;
        Ok(Some((process, false)))
    }
}

impl Hub {
    /// Sub-agent `id` got a slot or will never need one: its job no longer
    /// says that it waits in line.
    pub(super) fn left_line(&self, id: ProcessId) {
        let job = {
            let inner = self.inner.lock().expect(LOCK_POISONED);
            let record = inner.subagents.get(&id);
            record
                .filter(|r| r.phase != SubagentPhase::Queued)
                .map(|r| r.job)
        };
        let Some(job) = job else { return };
        let cleared = self.jobs.edit(job, |job| {
            if job.summary.status_line == WAITING_IN_LINE {
                job.summary.status_line.clear();
            }
        });
        if let Err(e) = cleared {
            tracing::warn!("could not update the status line of a job: {e}");
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use serde_json::{json, Value};

    use super::*;
    use crate::agent::{
        AdapterRegistry, AgentAdapter, AgentLaunchCtx, LaunchPlan, AUGGIE, CLAUDE_CODE,
    };
    use crate::assistant::{AssistantConfig, AutonomyMode};
    use crate::jobs::{JobOrigin, JobState, JobSummary};
    use crate::mcp::McpServer;
    use crate::platform::WslBackend;
    use crate::subagent::{SubagentConfig, SubagentInfo};

    /// Claude Code's own launch line, run by a script that notes what it got
    /// and then sits there, or crashes.
    pub(in crate::orchestrator) struct FakeCli {
        script: String,
        /// The sessions the CLI has a transcript of.
        stored: Mutex<Vec<String>>,
        pub(in crate::orchestrator) missing: AtomicBool,
        /// What it says about its version.
        pub(in crate::orchestrator) version: Mutex<Option<&'static str>>,
    }

    const VERSION: Option<&str> = Some("2.1.358 (Claude Code)");

    impl AgentAdapter for FakeCli {
        fn id(&self) -> &'static str {
            CLAUDE_CODE.id
        }

        fn display_name(&self) -> &'static str {
            "Fake"
        }

        fn binary(&self) -> &'static str {
            "fake"
        }

        fn build_launch(&self, ctx: &AgentLaunchCtx) -> CoreResult<LaunchPlan> {
            CLAUDE_CODE.build_launch(&AgentLaunchCtx {
                command_override: Some(&self.script),
                ..*ctx
            })
        }

        fn session_exists(&self, session: &str, _: Option<&WslBackend>) -> bool {
            self.stored.lock().unwrap().iter().any(|s| s == session)
        }

        fn is_available(&self, _: Option<&WslBackend>) -> bool {
            !self.missing.load(Ordering::SeqCst)
        }

        fn version(&self, _: Option<&str>) -> Option<String> {
            self.version.lock().unwrap().map(str::to_string)
        }
    }

    pub(in crate::orchestrator) struct Rig {
        pub(in crate::orchestrator) orch: Arc<Orchestrator>,
        server: McpServer,
        pub(in crate::orchestrator) cli: Arc<FakeCli>,
        pub(in crate::orchestrator) dir: PathBuf,
    }

    /// One run of Podium on the data in `dir`, with room for one sub-agent.
    pub(in crate::orchestrator) async fn open(dir: &Path) -> Rig {
        let cli = Arc::new(FakeCli {
            script: script(
                dir,
                "fake-cli",
                format!(
                    "printf '%s\\0' \"$@\" > '{0}/tmp-'$$\n\
                     mv '{0}/tmp-'$$ '{0}/argv-'$PODIUM_PROCESS_ID\n\
                     [ -e '{0}/crash' ] && exit 3\nexec sleep 60",
                    dir.display()
                ),
            ),
            stored: Mutex::default(),
            missing: AtomicBool::default(),
            version: Mutex::new(VERSION),
        });
        let config = SubagentConfig {
            max_running: 1,
            report_grace: Duration::from_millis(50),
            tick: Duration::from_millis(20),
            ..SubagentConfig::default()
        };
        let workspace = dir.join("assistant-workspace");
        open_with(dir, workspace, Arc::clone(&cli) as _, config, cli).await
    }

    /// The same with the real Claude Code.
    #[cfg(unix)]
    pub(in crate::orchestrator) async fn open_real(dir: &Path, workspace: PathBuf) -> Rig {
        let cli = Arc::new(FakeCli {
            script: String::new(),
            stored: Mutex::default(),
            missing: AtomicBool::default(),
            version: Mutex::new(VERSION),
        });
        let config = SubagentConfig::default();
        open_with(dir, workspace, Arc::new(CLAUDE_CODE), config, cli).await
    }

    /// An executable shell script in `dir`; its path.
    pub(in crate::orchestrator) fn script(dir: &Path, name: &str, body: String) -> String {
        let path = dir.join(name);
        crate::test_exe::write_exe(&path, &format!("#!/bin/sh\n{body}\n"));
        path.to_string_lossy().into_owned()
    }

    pub(in crate::orchestrator) async fn open_with(
        dir: &Path,
        workspace: PathBuf,
        adapter: Arc<dyn AgentAdapter>,
        config: SubagentConfig,
        cli: Arc<FakeCli>,
    ) -> Rig {
        let mut orch = Orchestrator::new()
            .with_adapters(AdapterRegistry::new(vec![adapter, Arc::new(AUGGIE)]))
            .with_subagent_config(config);
        if let Ok(max) = std::fs::read_to_string(dir.join("max-command-line")) {
            orch.max_command_line = max.parse().unwrap();
        }
        orch.set_agent_settings_path(dir.join("agents.json"));
        orch.set_assistant_autonomy(AutonomyMode::Full).unwrap();
        orch.set_jobs_path(dir.join("jobs.json"));
        let router = script(
            dir,
            "fake-router",
            format!("cat '{}/routed'", dir.display()),
        );
        orch.configure_assistant(AssistantConfig {
            command: router,
            cwd: Some(dir.to_path_buf()),
            data_dir: Some(dir.to_path_buf()),
        });
        orch.set_assistant_workspace(workspace).unwrap();
        let orch = Arc::new(orch);
        let wait = Duration::from_secs(30);
        let server = crate::mcp::start_with_answer_wait(Arc::clone(&orch), dir.join("mcp"), wait)
            .await
            .unwrap();
        orch.start_dispatcher();
        Rig {
            orch,
            server,
            cli,
            dir: dir.to_path_buf(),
        }
    }

    pub(in crate::orchestrator) async fn until<T>(
        what: &str,
        mut look: impl FnMut() -> Option<T>,
    ) -> T {
        for _ in 0..1000 {
            if let Some(found) = look() {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("timed out waiting for {what}");
    }

    /// The value after `flag`.
    pub(in crate::orchestrator) fn after<'a>(argv: &'a [String], flag: &str) -> &'a str {
        let at = argv.iter().position(|a| a == flag);
        &argv[at.unwrap_or_else(|| panic!("no {flag}")) + 1]
    }

    impl Rig {
        /// A job without a project, once it has its agent.
        async fn job(&self, kind: &str, title: &str) -> JobSummary {
            self.ask("Look at the sample notes", kind, title).await
        }

        async fn ask(&self, request: &str, kind: &str, title: &str) -> JobSummary {
            self.route(json!({ "project": "office", "kind": kind, "title": title }));
            let id = self
                .orch
                .job_create(request, None, JobOrigin::You, vec![])
                .await
                .unwrap()
                .id;
            until("an agent", || {
                let job = self.summary(id);
                job.agent.is_some().then_some(job)
            })
            .await
        }

        /// What the router says from now on.
        pub(in crate::orchestrator) fn route(&self, answer: Value) {
            let line = json!({
                "type": "result", "subtype": "success", "is_error": false,
                "result": answer.to_string(),
            });
            std::fs::write(self.dir.join("routed"), format!("{line}\n")).unwrap();
        }

        pub(in crate::orchestrator) fn summary(&self, id: JobId) -> JobSummary {
            self.orch.job_get(id).unwrap().summary
        }

        pub(in crate::orchestrator) fn process(&self, id: JobId) -> ProcessId {
            self.summary(id).agent.unwrap().process_id.unwrap()
        }

        async fn resume(&self, id: JobId) -> CoreResult<ProcessId> {
            let job = self.orch.job_get(id).unwrap();
            self.orch.resume_office_agent(&job).await
        }

        fn row(&self, process: ProcessId) -> Option<SubagentInfo> {
            let rows = self.orch.helpers();
            rows.into_iter().find(|s| s.id == process)
        }

        async fn phase(&self, process: ProcessId, phase: SubagentPhase) {
            until(&format!("{phase:?}"), || {
                (self.row(process)?.phase == phase).then_some(())
            })
            .await;
        }

        /// What the CLI of `process` was started with.
        pub(in crate::orchestrator) async fn argv(&self, process: ProcessId) -> Vec<String> {
            let file = self.dir.join(format!("argv-{process}"));
            until("a launch", || {
                let argv = std::fs::read_to_string(&file).ok()?;
                Some(argv.split_terminator('\0').map(str::to_string).collect())
            })
            .await
        }

        pub(in crate::orchestrator) fn stored(&self, session: &str) {
            self.cli.stored.lock().unwrap().push(session.to_string());
        }

        pub(in crate::orchestrator) async fn stop(self) {
            self.server.stop();
            self.orch.shutdown().await;
        }
    }

    /// An MCP request as the CLI started with `argv` makes it.
    pub(in crate::orchestrator) async fn request(
        argv: &[String],
        method: &str,
        params: Value,
    ) -> Value {
        let config = std::fs::read_to_string(after(argv, "--mcp-config")).unwrap();
        let config: Value = serde_json::from_str(&config).unwrap();
        let server = &config["mcpServers"]["podium"];
        let http = reqwest::Client::new();
        let mut session = None::<String>;
        let mut answer = String::new();
        for body in [
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": { "name": "podium-test", "version": "0.0.0" },
            } }),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": method, "params": params }),
        ] {
            let mut post = http
                .post(server["url"].as_str().unwrap())
                .header("content-type", "application/json")
                .header("accept", "application/json, text/event-stream")
                .body(body.to_string());
            for (name, value) in server["headers"].as_object().unwrap() {
                post = post.header(name, value.as_str().unwrap());
            }
            if let Some(session) = &session {
                post = post.header("mcp-session-id", session);
            }
            let response = post.send().await.unwrap();
            if let Some(id) = response.headers().get("mcp-session-id") {
                session = Some(id.to_str().unwrap().to_string());
            }
            answer = response.text().await.unwrap();
        }
        answer
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line.strip_prefix("data:")?).ok())
            .find(|message| message["id"] == 2)
            .unwrap_or_else(|| panic!("no answer in {answer}"))
    }

    pub(in crate::orchestrator) async fn call(
        argv: &[String],
        tool: &str,
        args: Value,
    ) -> Result<String, String> {
        let params = json!({ "name": tool, "arguments": args });
        let answer = request(argv, "tools/call", params).await;
        match answer["error"]["message"].as_str() {
            Some(error) => Err(error.to_string()),
            None => Ok(answer["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_string()),
        }
    }

    pub(in crate::orchestrator) async fn tools(argv: &[String]) -> Vec<String> {
        let answer = request(argv, "tools/list", json!({})).await;
        let tools = answer["result"]["tools"].as_array().unwrap().iter();
        let mut names: Vec<String> = tools
            .map(|tool| tool["name"].as_str().unwrap().to_string())
            .collect();
        names.sort();
        names
    }

    const READS: [&str; 8] = [
        "get_board",
        "get_process_output",
        "get_process_status",
        "list_processes",
        "list_projects",
        "list_scratchpads",
        "list_todos",
        "list_worktrees",
    ];

    pub(in crate::orchestrator) fn sorted(tools: &[&str]) -> Vec<String> {
        let mut tools: Vec<String> = [&READS, tools]
            .concat()
            .iter()
            .map(|t| t.to_string())
            .collect();
        tools.sort();
        tools
    }

    #[tokio::test(flavor = "multi_thread")]
    #[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
    async fn a_job_without_a_project_runs_ends_and_comes_back_like_any_other() {
        let dir = tempfile::tempdir().unwrap();
        let rig = open(dir.path()).await;
        let first = rig.job("lookup", "Sample notes").await;
        let agent = first.agent.clone().unwrap();
        let (id, process) = (first.id, agent.process_id.unwrap());
        assert_eq!(first.status_line, "");
        let argv = rig.argv(process).await;
        let session = agent.session_id.clone().expect("a session");
        assert_eq!(after(&argv, "--session-id"), session);

        // Reads and its own job, nothing else, by the server's own say.
        assert_eq!(
            tools(&argv).await,
            sorted(&[
                "job_ask",
                "job_done",
                "job_update",
                "routine_options",
                "routine_draft"
            ])
        );
        for tool in ["add_todo", "spawn_agent", "stop_process", "rename_session"] {
            let refused = call(&argv, tool, json!({})).await.unwrap_err();
            assert!(refused.contains("not available"), "{tool}: {refused}");
        }

        // The next one waits in line, and says so.
        let second = rig.job("full", "Sample script").await;
        let next = rig.process(second.id);
        assert_eq!(second.status_line, WAITING_IN_LINE);
        rig.phase(next, SubagentPhase::Queued).await;

        call(&argv, "job_update", json!({ "status": "Reading" }))
            .await
            .unwrap();
        assert_eq!(rig.summary(id).status_line, "Reading");
        let asking = tokio::spawn({
            let argv = argv.clone();
            async move { call(&argv, "job_ask", json!({ "question": "Which notes?" })).await }
        });
        let question = until("a call that waits", || {
            let question = rig.summary(id).question?;
            rig.orch.is_waited_for(question.id).then_some(question)
        })
        .await;
        rig.orch.job_answer(id, question.id, "Both").await.unwrap();
        assert_eq!(asking.await.unwrap().unwrap(), "Both");
        call(&argv, "job_done", json!({ "result": "Two notes." }))
            .await
            .unwrap();
        assert_eq!(rig.summary(id).state, JobState::Ready);
        let row = rig.row(process).unwrap();
        assert_eq!(row.phase, SubagentPhase::Done);
        assert_eq!(row.result.as_deref(), Some("Two notes."));
        // Still named by its job, so its terminal can be read.
        assert_eq!(rig.process(id), process);

        let next_argv = rig.argv(next).await;
        until("its turn to show", || {
            rig.summary(second.id).status_line.is_empty().then_some(())
        })
        .await;
        let listed = tools(&next_argv).await;
        assert_eq!(listed.len(), 35, "{listed:?}");
        assert!(listed.iter().any(|t| t == "job_done"));

        // Two at once bring back one agent, which waits for the slot.
        rig.stored(&session);
        let (one, two) = tokio::join!(rig.resume(id), rig.resume(id));
        let back = one.unwrap();
        assert_eq!(two.unwrap(), back);
        assert_ne!(back, process);
        rig.phase(back, SubagentPhase::Queued).await;
        assert!(rig.row(process).is_none(), "one agent, one row");
        let job = rig.summary(id);
        assert_eq!(job.status_line, WAITING_IN_LINE);
        let expected = JobAgent {
            process_id: Some(back),
            ..agent.clone()
        };
        assert_eq!(job.agent, Some(expected));

        call(&next_argv, "job_done", json!({ "result": "Done." }))
            .await
            .unwrap();
        let back_argv = rig.argv(back).await;
        // On its session, without the request again, and for the rest exactly
        // the launch it had.
        let head = argv.iter().position(|a| *a == session).unwrap() + 1;
        assert_eq!(back_argv[..2], ["--resume".to_string(), session.clone()]);
        let (old_tag, tag) = (
            process.to_string()[..8].to_string(),
            back.to_string()[..8].to_string(),
        );
        let same: Vec<String> = argv[head..]
            .iter()
            .map(|a| {
                a.replace(&process.to_string(), &back.to_string())
                    .replace(&old_tag, &tag)
            })
            .collect();
        assert_eq!(back_argv[2..], same);
        assert!(same.iter().any(|a| a == "bypassPermissions"));
        let info = rig.orch.process_info(back).unwrap();
        assert_eq!((info.name, info.color), (agent.name, agent.color));
        assert_eq!(
            tools(&back_argv).await,
            sorted(&[
                "job_ask",
                "job_done",
                "job_update",
                "routine_options",
                "routine_draft"
            ])
        );
        // Still there: no second one.
        assert_eq!(rig.resume(id).await.unwrap(), back);
        until("its turn to show", || {
            rig.summary(id).status_line.is_empty().then_some(())
        })
        .await;
        call(&back_argv, "job_done", json!({ "result": "Again." }))
            .await
            .unwrap();
        // The key of its earlier run is worth nothing now.
        assert!(call(&argv, "job_done", json!({ "result": "Old" }))
            .await
            .is_err());
        rig.stop().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    #[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
    async fn a_follow_up_while_podium_ends_it_is_no_stop_of_the_user_s() {
        let dir = tempfile::tempdir().unwrap();
        let rig = open(dir.path()).await;
        rig.orch.watch_jobs(crate::JobWatchConfig {
            tick: Duration::from_millis(5),
            ..Default::default()
        });
        let job = rig.job("lookup", "Sample notes").await;
        let agent = job.agent.unwrap();
        let process = agent.process_id.unwrap();
        rig.stored(&agent.session_id.unwrap());
        let argv = rig.argv(process).await;
        call(&argv, "job_done", json!({ "result": "Two notes." }))
            .await
            .unwrap();
        rig.orch.job_send(job.id, "And the third?").await.unwrap();
        let back = rig.process(job.id);
        assert_ne!(back, process);
        rig.argv(back).await;
        assert!(!rig.orch.jobs.get(job.id).unwrap().dispatch.stopped);
        rig.orch.user_stop_process(back).await.unwrap();
        assert!(rig.orch.jobs.get(job.id).unwrap().dispatch.stopped);
        rig.stop().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    #[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
    async fn a_job_says_why_the_agent_that_waited_in_line_is_not_there() {
        let dir = tempfile::tempdir().unwrap();
        let rig = open(dir.path()).await;
        rig.orch.watch_jobs(crate::JobWatchConfig {
            tick: Duration::from_millis(5),
            ..Default::default()
        });
        let first = rig.job("lookup", "Sample notes").await;
        let next = rig.job("lookup", "Sample script").await;
        let last = rig.job("lookup", "Sample export").await;
        assert_eq!(last.status_line, WAITING_IN_LINE);

        // The user stops the last one, still in line.
        rig.orch
            .user_stop_process(rig.process(last.id))
            .await
            .unwrap();
        until("the job to say it", || {
            (rig.summary(last.id).status_line == crate::jobs::STOPPED).then_some(())
        })
        .await;
        assert_eq!(rig.summary(last.id).question, None);

        // The other one gets its turn, and no terminal takes this command.
        {
            let mut inner = rig.orch.inner.lock().unwrap();
            let p = inner.processes.get_mut(&rig.process(next.id)).unwrap();
            p.spec.command.push('\0');
        }
        let process = rig.process(first.id);
        rig.argv(process).await;
        rig.orch.user_stop_process(process).await.unwrap();
        let question = until("a question", || rig.summary(next.id).question).await;
        assert_eq!(question.options, ["Try again"]);
        let started = "The agent could not start: ";
        assert!(question.text.starts_with(started), "{question:?}");
        let again = rig.orch.job_answer(next.id, question.id, "Try again");
        again.await.unwrap();
        rig.argv(rig.process(next.id)).await;
        let job = rig.summary(next.id);
        assert_eq!((job.state, job.question), (JobState::Working, None));
        rig.stop().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    #[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
    async fn one_in_line_does_not_start_for_a_job_the_user_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let rig = open(dir.path()).await;
        let first = rig.job("lookup", "Sample notes").await;
        let next = rig.job("lookup", "Sample script").await;
        // Their stop came just before the job had this process.
        let stopped = rig
            .orch
            .jobs
            .edit(next.id, |job| job.dispatch.stopped = true);
        stopped.unwrap();
        rig.orch
            .user_stop_process(rig.process(first.id))
            .await
            .unwrap();
        let process = rig.process(next.id);
        rig.phase(process, SubagentPhase::Failed).await;
        let status = rig.orch.process_info(process).unwrap().status;
        assert_eq!(status, ProcessStatus::NotStarted);
        rig.stop().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    #[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
    async fn a_crash_or_a_stop_ends_it_and_a_lost_session_is_not_tried_again() {
        let dir = tempfile::tempdir().unwrap();
        let rig = open(dir.path()).await;
        let first = rig.job("full", "Sample script").await;
        let session = first.agent.unwrap().session_id.unwrap();
        rig.stored(&session);
        let process = rig.process(first.id);
        rig.argv(process).await;

        // Cancelled while it waits: the job no longer says that it does.
        let second = rig.job("lookup", "Sample notes").await;
        assert_eq!(second.status_line, WAITING_IN_LINE);
        let queued = rig.process(second.id);
        rig.orch.user_stop_process(queued).await.unwrap();
        rig.phase(queued, SubagentPhase::Stopped).await;
        assert_eq!(rig.summary(second.id).status_line, "");

        rig.orch.stop_process(process).await.unwrap();
        // At once, while it is still stopping. It crashes on its session.
        std::fs::write(dir.path().join("crash"), "").unwrap();
        let back = rig.resume(first.id).await.unwrap();
        rig.phase(back, SubagentPhase::Failed).await;
        // So that session is not tried again.
        let refused = rig.resume(first.id).await;
        assert!(matches!(refused, Err(CoreError::SessionNotFound)));
        rig.stop().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    #[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
    async fn after_a_restart_it_comes_back_with_the_rights_it_had() {
        let dir = tempfile::tempdir().unwrap();
        let rig = open(dir.path()).await;
        let job = rig.job("lookup", "Sample notes").await;
        let agent = job.agent.unwrap();
        rig.argv(agent.process_id.unwrap()).await;
        rig.stop().await;

        let rig = open(dir.path()).await;
        assert_eq!(rig.summary(job.id).agent.unwrap().process_id, None);
        // No transcript of it.
        let refused = rig.resume(job.id).await;
        assert!(matches!(refused, Err(CoreError::SessionNotFound)));
        let session = agent.session_id.clone().unwrap();
        rig.stored(&session);
        let back = rig.resume(job.id).await.unwrap();
        let argv = rig.argv(back).await;
        assert_eq!(after(&argv, "--resume"), session);
        assert_eq!(
            after(&argv, "--disallowedTools"),
            crate::subagent::lookup_disallowed_tools().join(",")
        );
        let expected = JobAgent {
            process_id: Some(back),
            ..agent
        };
        assert_eq!(rig.summary(job.id).agent, Some(expected.clone()));
        rig.stop().await;

        // The file can be edited, and what it says ends up on a shell line.
        let rig = open(dir.path()).await;
        let evil = JobAgent {
            process_id: None,
            session_id: Some("x; touch pwned".to_string()),
            ..expected
        };
        rig.stored("x; touch pwned");
        rig.orch.job_set_agent(job.id, evil).unwrap();
        let refused = rig.resume(job.id).await;
        assert!(matches!(refused, Err(CoreError::SessionNotFound)));
        rig.stop().await;
    }

    /// A real Claude Code session, on Haiku: a lookup job that asks, finishes
    /// and comes back on its session. Costs a few cents and needs a login, so
    /// it only runs by hand, from a checkout Claude Code trusts:
    /// `cargo test -p podium-core --lib live_office -- --ignored --nocapture`
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "starts a real Claude Code session"]
    async fn live_office_job_asks_finishes_and_comes_back() {
        // Started from inside a Claude Code session, the child would take
        // itself for a part of it.
        for (key, _) in std::env::vars() {
            let inherited = key.starts_with("CLAUDE") && key != "CLAUDE_CONFIG_DIR";
            if inherited || key == "AI_AGENT" {
                std::env::remove_var(key);
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let workspace = tempfile::tempdir_in(workspace).unwrap();
        let rig = open_real(dir.path(), workspace.path().canonicalize().unwrap()).await;
        let request = "This is a test. Ask me which colour I like best, red or blue, with the \
             job_ask tool. Then hand in only that colour as the result. Read no files.";
        let job = rig.ask(request, "lookup", "Favourite colour").await;
        let (id, agent) = (job.id, job.agent.unwrap());
        let process = agent.process_id.unwrap();

        let outcome = async {
            let question = rig
                .see(process, "a question", || rig.summary(id).question)
                .await?;
            rig.orch.job_answer(id, question.id, "blue").await.unwrap();
            let ready = |word: &'static str| {
                let rig = &rig;
                move || {
                    let job = rig.orch.job_get(id).unwrap();
                    let last = job.thread.last()?.text.to_lowercase();
                    (job.summary.state == JobState::Ready && last.contains(word)).then_some(last)
                }
            };
            let result = rig.see(process, "a result", ready("blue")).await?;
            println!("result: {result}");
            rig.see(process, "its end", || {
                let status = rig.orch.process_info(process).unwrap().status;
                (!matches!(status, ProcessStatus::Running { .. })).then_some(())
            })
            .await?;

            let back = rig.resume(id).await.map_err(|e| e.to_string())?;
            let again = "Which colour did I choose? Hand in a new result with job_done: that \
                 colour, followed by the code word SAMPLE.";
            let sent = rig.orch.deliver(back, crate::jobs::ThreadFrom::You, again);
            println!("delivery: {:?}", sent.await);
            let result = rig.see(back, "a second result", ready("sample")).await?;
            println!("result: {result}");
            assert!(result.contains("blue"), "it knows its session: {result}");
            let now = rig.summary(id).agent.unwrap();
            assert_eq!(now.session_id, agent.session_id);
            Ok::<_, String>(())
        }
        .await;
        rig.stop().await;
        outcome.unwrap();
    }

    #[cfg(unix)]
    impl Rig {
        /// [`until`], for as long as a real model may take. Shows the screen
        /// of `process` when it takes longer.
        pub(in crate::orchestrator) async fn see<T>(
            &self,
            process: ProcessId,
            what: &str,
            mut look: impl FnMut() -> Option<T>,
        ) -> Result<T, String> {
            for _ in 0..600 {
                if let Some(found) = look() {
                    println!("{what}");
                    return Ok(found);
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            let screen = self.orch.tail_text(process, 6000).await;
            Err(format!("not seen: {what}\n{screen:?}"))
        }
    }
}
