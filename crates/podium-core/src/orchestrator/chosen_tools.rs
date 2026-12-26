//! Agents that are held to the tools the user chose for them
//! ([`crate::tool_grant`]).

use super::{Orchestrator, LOCK_POISONED};
use crate::error::CoreResult;
use crate::ids::{ProcessId, ProjectId};
use crate::jobs::JobSummary;
use crate::routines::Run;
use crate::tool_grant::ToolGrant;

impl Orchestrator {
    /// [`Self::job_create`] with an agent that has the tools in `grant` and no
    /// others, however it is started. Refused when one of them is no name of a
    /// tool or server. No router looks at it: without a project the agent works
    /// in none. `run` says of which routine it is a run, on which model.
    ///
    /// Not async, for whoever writes the job down elsewhere too: what becomes
    /// of it waits for that.
    pub(super) fn job_create_with_tools(
        &self,
        text: &str,
        project_id: Option<ProjectId>,
        grant: ToolGrant,
        run: Option<Run>,
    ) -> CoreResult<JobSummary> {
        let project = self.job_project(project_id)?;
        let id = self.jobs.create_with_grant(text, project, grant, run)?;
        self.sync_job_projects();
        self.dispatch_in_background(id, Vec::new());
        Ok(self.jobs.get(id)?.summary)
    }

    /// The tools the user chose for the agent in this process.
    pub(crate) fn grant(&self, id: ProcessId) -> Option<ToolGrant> {
        let inner = self.inner.lock().expect(LOCK_POISONED);
        inner.processes.get(&id)?.grant.clone()
    }

    /// Whether the agent in this process may do less than an ordinary one.
    pub(super) fn is_held(&self, id: ProcessId) -> bool {
        self.only_reads(id) || self.grant(id).is_some()
    }
}

#[cfg(all(test, unix))]
mod live;

/// What such an agent gets on its real launch line and from the real MCP
/// server, on every way to start it.
#[cfg(all(test, unix))]
mod tests {

    use serde_json::{json, Value};

    use super::*;
    use crate::agent::AUGGIE;
    use crate::ids::JobId;
    use crate::jobs::{Intake, JobOrigin, JobState};
    use crate::orchestrator::office::tests::{after, call, open, tools, until, Rig};
    use crate::tool_grant::FileAccess;

    const LOOK: &str = "mcp__notes__look";

    fn grant(files: FileAccess) -> ToolGrant {
        ToolGrant {
            mcp: vec![LOOK.to_string()],
            files,
            denied_tools: vec!["mcp__notes__send".to_string()],
            denied_servers: vec!["claude.ai Mail".to_string()],
            ..ToolGrant::default()
        }
    }

    /// The project "webshop", with args of its own, and the user's.
    async fn project(rig: &Rig) -> ProjectId {
        let root = rig.dir.join("webshop");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("podium.yml"),
            "agents:\n  default_adapter: auggie\n  \
             extra_args: [\"--dangerously-skip-permissions\", \"--effort=high\"]\n",
        )
        .unwrap();
        let args = [
            "--dangerously-skip-permissions",
            "--allowedTools",
            "Bash,Write",
            "--tools=default",
            "--settings",
            "{\"disableAllHooks\":true}",
            "--setting-sources=user",
            "--add-dir",
            "/tmp",
            "--resume",
            "00000000-0000-4000-8000-000000000001",
            "--model",
            "opus",
        ];
        rig.orch
            .set_agent_override("claude-code", None, args.map(String::from).to_vec())
            .unwrap();
        rig.orch.open_project(root).await.unwrap()
    }

    async fn job(rig: &Rig, project: Option<ProjectId>, grant: ToolGrant) -> JobId {
        let job = rig.orch.job_create_with_tools("Look", project, grant, None);
        job.unwrap().id
    }

    /// The job's agent, once it is another than `before`.
    async fn agent(rig: &Rig, id: JobId, before: Option<ProcessId>) -> ProcessId {
        until("an agent", || {
            let process = rig.summary(id).agent?.process_id;
            process.filter(|process| Some(*process) != before)
        })
        .await
    }

    /// The launch without what is new each time.
    fn same(argv: &[String], process: ProcessId) -> Vec<String> {
        let id = process.to_string();
        let from = argv.iter().position(|a| a == "--model").unwrap();
        let rest = argv[from..].iter();
        rest.map(|a| a.replace(&id, "ID").replace(&id[..8], "TAG"))
            .collect()
    }

    /// Everything that holds it, on the CLI and on the server.
    async fn is_held(rig: &Rig, process: ProcessId, argv: &[String], grant: &ToolGrant) {
        let flags = argv.iter().map(String::as_str);
        let flags: Vec<&str> = flags.filter(|a| a.starts_with('-')).collect();
        let office = rig.orch.is_subagent(process);
        let mut all = vec![
            match argv.iter().any(|a| a == "--resume") {
                true => "--resume",
                false => "--session-id",
            },
            "--model",
            "--effort",
            "--tools",
            "--permission-mode",
            "--setting-sources",
            "--mcp-config",
            "--settings",
            "-n",
            "--append-system-prompt",
        ];
        // `podium.yml` is a project's, and the folder of helpers is shared.
        let not_here = ["--setting-sources", "--effort"][usize::from(office)];
        all.retain(|flag| *flag != not_here);
        assert_eq!(flags, all);
        assert_eq!(after(argv, "--model"), "opus");
        assert_eq!(after(argv, "--permission-mode"), "dontAsk");
        let settings: Value = serde_json::from_str(after(argv, "--settings")).unwrap();
        assert_eq!(settings["disableAllHooks"], false);
        let hook = &settings["hooks"]["PreToolUse"][0];
        let matcher = hook["matcher"].as_str().unwrap();
        assert!(matcher.starts_with("^(?!(?:mcp__notes__look|mcp__podium__job_update|"));
        assert!(matcher.ends_with(")$).*"), "{matcher}");
        assert_eq!(hook["hooks"][0]["onFailure"], "block");

        let mut own: Vec<&str> = grant.podium_tools().to_vec();
        own.sort();
        let project = rig.orch.process_info(process).unwrap().project_id;
        let config = after(argv, "--mcp-config");
        let on_file = std::fs::read_to_string(config).unwrap();
        let route = match grant.files {
            FileAccess::Edit => "/mcp",
            _ => "/mcp-lookup",
        };
        assert!(on_file.contains(&format!("{route}\"")), "{on_file}");
        for other in ["/mcp-lookup", "/mcp"] {
            let there = on_file.replace(&format!("{route}\""), &format!("{other}\""));
            std::fs::write(config, there).unwrap();
            // The lookup route has no worktrees for anyone.
            let mut here = own.clone();
            here.retain(|tool| other == "/mcp" || *tool != "create_worktree");
            assert_eq!(tools(argv).await, here, "{other}");
            let all = crate::mcp::tools::PodiumTools::all_tool_names();
            for tool in all.iter().filter(|tool| !own.contains(&tool.as_str())) {
                let args = json!({
                    "process_id": process.to_string(), "project_id": project.to_string(),
                });
                let refused = call(argv, tool, args).await.unwrap_err();
                assert!(
                    refused.contains("the user chose the tools"),
                    "{other} {tool}: {refused}"
                );
            }
        }
        std::fs::write(config, on_file).unwrap();
        let elsewhere = json!({ "project_id": ProjectId::new().to_string(), "name": "x" });
        let refused = call(argv, "create_worktree", elsewhere).await.unwrap_err();
        assert!(refused.contains("in its own project"), "{refused}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn every_way_to_start_is_held_to_the_chosen_tools() {
        for (in_project, files) in [
            (true, FileAccess::Edit),
            (true, FileAccess::None),
            (false, FileAccess::Read),
        ] {
            let grant = grant(files);
            let dir = tempfile::tempdir().unwrap();
            let run = || async {
                let rig = open(dir.path()).await;
                let sessions = rig.dir.join("sessions.json");
                rig.orch.set_session_memory_path(sessions);
                rig.orch.set_agent_remember_sessions(true).unwrap();
                rig
            };
            let mut rig = run().await;
            let opened = project(&rig).await;
            let project_id = in_project.then_some(opened);

            // Started for the job.
            let id = job(&rig, project_id, grant.clone()).await;
            let first = agent(&rig, id, None).await;
            let argv = rig.argv(first).await;
            is_held(&rig, first, &argv, &grant).await;
            let session = after(&argv, "--session-id").to_string();
            rig.stored(&session);
            let line = same(&argv, first);

            // By a message, on its session.
            let mut process = first;
            let gone = |process: ProcessId| {
                let _ = std::fs::remove_file(dir.path().join(format!("argv-{process}")));
            };
            rig.orch.stop_process(process).await.unwrap();
            rig.orch.wait_until_stopped(process).await.unwrap();
            gone(process);
            rig.orch.job_send(id, "Any news?").await.unwrap();
            process = rig.process(id);
            let argv = rig.argv(process).await;
            assert_eq!(after(&argv, "--resume"), session);
            is_held(&rig, process, &argv, &grant).await;
            assert_eq!(same(&argv, process), line);

            // Again, once it crashed.
            let crash = dir.path().join("crash");
            std::fs::write(&crash, "").unwrap();
            rig.orch.stop_process(process).await.unwrap();
            rig.orch.wait_until_stopped(process).await.unwrap();
            gone(process);
            rig.orch.job_send(id, "Go on").await.unwrap();
            process = rig.process(id);
            assert_eq!(same(&rig.argv(process).await, process), line);
            rig.orch.wait_until_stopped(process).await.unwrap();
            std::fs::remove_file(&crash).unwrap();
            gone(process);
            rig.orch.job_send(id, "And again").await.unwrap();
            process = rig.process(id);
            let argv = rig.argv(process).await;
            is_held(&rig, process, &argv, &grant).await;
            assert_eq!(same(&argv, process), line);

            if in_project {
                // By the user, in the list of processes.
                rig.orch.stop_process(process).await.unwrap();
                rig.orch.wait_until_stopped(process).await.unwrap();
                gone(process);
                rig.orch.start_process(process).await.unwrap();
                let argv = rig.argv(process).await;
                is_held(&rig, process, &argv, &grant).await;
                assert_eq!(same(&argv, process), line);

                // A fresh one in its place.
                let fresh = rig.orch.respawn_agent(process, "Yes", None).await.unwrap();
                assert_ne!(fresh, process);
                let argv = rig.argv(fresh).await;
                is_held(&rig, fresh, &argv, &grant).await;
                let (new, old) = (same(&argv, fresh), &line);
                assert_eq!(new[..new.len() - 1], old[..old.len() - 1]);
                rig.stored(after(&argv, "--session-id"));
                process = fresh;
            }

            // In another run of Podium: with its project, or by a message.
            let sessions: Vec<String> = [session, process.to_string()].to_vec();
            rig.stop().await;
            rig = run().await;
            sessions.iter().for_each(|session| rig.stored(session));
            project(&rig).await;
            if !in_project {
                rig.orch.job_send(id, "And now?").await.unwrap();
            }
            let again = agent(&rig, id, Some(process)).await;
            let argv = rig.argv(again).await;
            assert!(sessions.contains(&after(&argv, "--resume").to_string()));
            is_held(&rig, again, &argv, &grant).await;
            rig.stop().await;
        }
    }

    /// Why no agent was started on the job.
    async fn refused(rig: &Rig, id: JobId) -> String {
        until("a question", || rig.summary(id).question).await;
        let ran = std::fs::read_dir(&rig.dir).unwrap().flatten();
        let ran = ran.filter(|e| e.file_name().to_string_lossy().starts_with("argv-"));
        assert_eq!(ran.count(), 0);
        assert_eq!(rig.summary(id).agent, None);
        let thread = rig.orch.job_get(id).unwrap().thread;
        let why = thread.iter().rev().find(|e| e.text.contains("No agent"));
        why.unwrap().text.clone()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_that_cannot_be_held_does_not_start() {
        let dir = tempfile::tempdir().unwrap();
        let rig = open(dir.path()).await;
        let project = project(&rig).await;
        for project in [Some(project), None] {
            for (version, why) in [
                (Some("2.1.357 (Claude Code)"), "2.1.357 is installed"),
                (Some("sample"), "could not tell which version"),
                (None, "could not tell which version"),
            ] {
                *rig.cli.version.lock().unwrap() = version;
                let id = job(&rig, project, grant(FileAccess::Read)).await;
                let said = refused(&rig, id).await;
                assert!(said.contains(why), "{said}");
            }
        }
        *rig.cli.version.lock().unwrap() = Some("2.2.0 (Claude Code)");

        // The file with the jobs can be written by others.
        let id = job(&rig, Some(project), grant(FileAccess::Read)).await;
        let process = agent(&rig, id, None).await;
        rig.argv(process).await;
        rig.orch.stop_process(process).await.unwrap();
        rig.orch.wait_until_stopped(process).await.unwrap();
        rig.orch
            .jobs
            .edit(id, |job| {
                let grant = job.dispatch.grant.as_mut().unwrap();
                grant.mcp.push("x|.*".to_string());
            })
            .unwrap();
        let failed = rig.orch.respawn_agent(process, "Yes", None).await;
        assert!(failed.unwrap_err().to_string().contains("not the name"));

        // Another CLI, asked for by whoever takes over.
        rig.orch
            .jobs
            .edit(id, |job| {
                job.dispatch.grant.as_mut().unwrap().mcp.pop();
            })
            .unwrap();
        let job = rig.orch.jobs.get(id).unwrap();
        let spawn = crate::orchestrator::AgentSpawn {
            adapter_id: Some(AUGGIE.id.to_string()),
            ..crate::orchestrator::dispatch::job_spawn(&job, project)
        };
        let failed = rig.orch.spawn_agent_inner(spawn).await.unwrap_err();
        assert!(failed.to_string().contains("Claude Code only"), "{failed}");
        rig.stop().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn names_that_are_none_make_no_job() {
        let dir = tempfile::tempdir().unwrap();
        let rig = open(dir.path()).await;
        let bad = ToolGrant {
            mcp: vec!["mcp__notes__.*".to_string()],
            ..ToolGrant::default()
        };
        let made = rig.orch.job_create_with_tools("Look", None, bad, None);
        assert!(made.is_err());
        assert!(rig.orch.jobs_list().is_empty());
        rig.stop().await;
    }

    /// Without its job Podium no longer knows what it may do.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_whose_job_is_gone_does_not_come_back_as_an_ordinary_one() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = dir.path().join("sessions.json");
        let rig = open(dir.path()).await;
        rig.orch.set_session_memory_path(sessions.clone());
        rig.orch.set_agent_remember_sessions(true).unwrap();
        let project_id = project(&rig).await;
        let id = job(&rig, Some(project_id), grant(FileAccess::None)).await;
        let process = agent(&rig, id, None).await;
        let argv = rig.argv(process).await;
        let session = after(&argv, "--session-id").to_string();
        rig.orch
            .jobs
            .edit(id, |job| {
                job.summary.agent = None;
                job.summary.state = JobState::Done;
            })
            .unwrap();
        let failed = rig.orch.respawn_agent(process, "Yes", Some("Look")).await;
        assert!(failed.unwrap_err().to_string().contains("is gone"));
        rig.stop().await;

        std::fs::remove_file(dir.path().join("jobs.json")).unwrap();
        let rig = open(dir.path()).await;
        rig.orch.set_session_memory_path(sessions);
        rig.orch.set_agent_remember_sessions(true).unwrap();
        rig.stored(&session);
        // The args of the user name a session, and then nothing is restored.
        let none = rig.orch.set_agent_override("claude-code", None, vec![]);
        none.unwrap();
        let root = dir.path().join("webshop");
        let project_id = rig.orch.open_project(root).await.unwrap();
        let agents = rig.orch.list_processes(Some(project_id));
        assert!(agents.is_empty(), "{agents:?}");
        rig.stop().await;
    }

    /// The CLI can still run when its row is gone.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_call_of_an_agent_podium_no_longer_has_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let rig = open(dir.path()).await;
        let project_id = project(&rig).await;
        let id = job(&rig, Some(project_id), grant(FileAccess::Edit)).await;
        let process = agent(&rig, id, None).await;
        let argv = rig.argv(process).await;
        let config = std::fs::read(after(&argv, "--mcp-config")).unwrap();
        rig.orch.remove_process(process).await.unwrap();
        std::fs::write(after(&argv, "--mcp-config"), config).unwrap();
        for tool in ["list_projects", "job_update", "spawn_agent"] {
            let refused = call(&argv, tool, json!({})).await.unwrap_err();
            assert!(
                refused.contains("Podium no longer has it"),
                "{tool}: {refused}"
            );
        }
        rig.stop().await;
    }

    /// Without `create_worktree` it cannot do what it would be told.
    #[tokio::test(flavor = "multi_thread")]
    async fn only_one_that_edits_is_told_to_work_in_a_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let rig = open(dir.path()).await;
        rig.orch.set_agent_suggest_worktree(true).unwrap();
        let project_id = project(&rig).await;
        let git = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir.path().join("webshop"))
            .status();
        assert!(git.unwrap().success());
        for files in [FileAccess::None, FileAccess::Read, FileAccess::Edit] {
            let id = job(&rig, Some(project_id), grant(files)).await;
            let process = agent(&rig, id, None).await;
            let argv = rig.argv(process).await;
            let identity = after(&argv, "--append-system-prompt");
            assert!(identity.contains(LOOK));
            let told = identity.contains("isolated git worktree");
            assert_eq!(told, files == FileAccess::Edit, "{files:?}");
        }
        rig.stop().await;
    }

    /// It may have written what the repository's hook runs.
    #[tokio::test(flavor = "multi_thread")]
    async fn its_worktree_runs_no_hook_of_the_repository() {
        let dir = tempfile::tempdir().unwrap();
        let rig = open(dir.path()).await;
        let project_id = project(&rig).await;
        let root = dir.path().join("webshop");
        let ran = dir.path().join("ran");
        let hook = format!("#!/bin/sh\ntouch '{}'\n", ran.display());
        std::fs::create_dir(root.join(".githooks")).unwrap();
        crate::test_exe::write_exe(&root.join(".githooks/post-checkout"), &hook);
        for args in [
            &["init", "-q"][..],
            &["config", "core.hooksPath", ".githooks"],
            &["config", "user.name", "Ada"],
            &["config", "user.email", "ada@example.com"],
            &["config", "commit.gpgsign", "false"],
            &["commit", "-q", "--allow-empty", "-m", "Sample"],
        ] {
            let git = std::process::Command::new("git")
                .args(args)
                .current_dir(&root)
                .status();
            assert!(git.unwrap().success(), "{args:?}");
        }
        // With a shell it makes one itself as well.
        for shell in [false, true] {
            let chosen = ToolGrant {
                shell,
                ..grant(FileAccess::Edit)
            };
            let id = job(&rig, Some(project_id), chosen).await;
            let process = agent(&rig, id, None).await;
            let argv = rig.argv(process).await;
            let args = json!({ "project_id": project_id.to_string(), "name": "sample" });
            call(&argv, "create_worktree", args).await.unwrap();
            assert_eq!(ran.exists(), shell);
        }
        rig.stop().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_colleagues_job_keeps_the_stricter_lock() {
        let dir = tempfile::tempdir().unwrap();
        let rig = open(dir.path()).await;
        let project_id = project(&rig).await;
        let project = rig.orch.job_project(Some(project_id)).unwrap();
        let origin = JobOrigin::Colleague {
            name: "Ada".to_string(),
            source: "Slack".to_string(),
            conversation: "C1".to_string(),
            thread: "1.1".to_string(),
            trusted: true,
        };
        let id = rig
            .orch
            .jobs
            .create_from_message("Look", "Look", origin, Intake::default())
            .unwrap();
        rig.orch
            .jobs
            .edit(id, |job| {
                job.summary.project = project;
                job.dispatch.grant = Some(ToolGrant {
                    shell: true,
                    ..grant(FileAccess::Edit)
                });
            })
            .unwrap();
        let job = rig.orch.jobs.get(id).unwrap();
        let spawn = crate::orchestrator::dispatch::job_spawn(&job, project_id);
        let process = rig.orch.spawn_agent_inner(spawn).await.unwrap();
        let argv = rig.argv(process).await;
        assert!(argv.iter().any(|a| a == "--restricted"));
        assert_eq!(after(&argv, "--tools"), "Read,Grep,Glob,ToolSearch");
        assert!(!argv.iter().any(|a| a.contains(LOOK)));
        assert_eq!(tools(&argv).await, ["job_ask", "job_done", "job_update"]);
        rig.stop().await;
    }
}
