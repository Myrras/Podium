//! A job and what happens to the agent behind it, on real PTYs. The fake CLI
//! keeps a status file like Claude Code's, and is `cat -v` on a raw terminal:
//! it shows every byte it was typed, Enter as `^M`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use podium_core::mcp::{self, McpServer, CALLER_HEADER};
use podium_core::platform::WslBackend;
use podium_core::proactivity::{self, ProactivityConfig};
use podium_core::{
    AdapterRegistry, AgentAdapter, AgentLaunchCtx, AssistantConfig, AutonomyMode, CoreResult,
    Delivery, Job, JobId, JobOrigin, JobQuestion, JobState, JobWatchConfig, LaunchPlan,
    Orchestrator, ProcessId, ProcessStatus, ProjectId, RestartCommands, SubagentConfig,
    SubagentKind, SupervisorConfig, ThreadFrom,
};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::sleep;

const STOPPED: &str = "The agent is stopped. Write something to go on.";
/// How a message about a missing result, or about being cut off, begins.
const NUDGE: &str = "Your turn ended";
const CUT_OFF: &str = "You were cut off";

/// Where the fake CLIs keep their status: Podium looks there too.
static CONFIG: LazyLock<PathBuf> = LazyLock::new(|| {
    let dir = std::env::temp_dir().join(format!("podium-lifecycle-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("sessions")).unwrap();
    std::env::set_var("CLAUDE_CONFIG_DIR", &dir);
    dir
});

fn status_file(process: ProcessId) -> PathBuf {
    CONFIG.join("sessions").join(format!("{process}.json"))
}

fn session_name(process: ProcessId) -> String {
    format!("podium-{}", &process.to_string()[..8])
}

struct Launch {
    process: ProcessId,
    kind: Option<SubagentKind>,
    prompt: Option<String>,
    /// What it calls the MCP server with.
    key: String,
}

struct FakeCli {
    launches: Mutex<Vec<Launch>>,
    /// Whether it still has its conversations.
    stored: AtomicBool,
}

impl AgentAdapter for FakeCli {
    fn id(&self) -> &'static str {
        "claude-code"
    }

    fn display_name(&self) -> &'static str {
        "Fake"
    }

    fn binary(&self) -> &'static str {
        "fake-agent"
    }

    fn build_launch(&self, ctx: &AgentLaunchCtx) -> CoreResult<LaunchPlan> {
        self.launches.lock().unwrap().push(Launch {
            process: ctx.process_id,
            kind: ctx.subagent,
            prompt: ctx.prompt.map(str::to_string),
            key: ctx.caller_key.unwrap_or_default().to_string(),
        });
        // At work from the start, and long enough to take a message.
        let status = format!(
            "{{\"startedAt\":'$(date +%s)'000,\"name\":\"{}\",\"status\":\"busy\",\
             \"statusUpdatedAt\":0}}",
            session_name(ctx.process_id)
        );
        let file = status_file(ctx.process_id);
        let bin = format!(
            "f() {{ stty raw -echo; echo '{status}' > '{0}.new'; mv '{0}.new' '{0}'; \
             printf '<%s %s>' \"$1\" \"$2\"; exec cat -v; }}; f",
            file.display()
        );
        let restart = RestartCommands {
            bin,
            prompt: None,
            tail: String::new(),
            tail_on_job: None,
            new_flag: "--session-id",
            resume_flag: "--resume",
        };
        Ok(LaunchPlan {
            command: restart.fresh(&ctx.process_id.to_string()),
            env: Vec::new(),
            restart: Some(restart),
        })
    }

    fn session_exists(&self, _session_id: &str, _wsl: Option<&WslBackend>) -> bool {
        self.stored.load(Ordering::SeqCst)
    }

    fn is_available(&self, _wsl: Option<&WslBackend>) -> bool {
        true
    }
}

/// Nothing happens by itself, except what a test turns on.
fn config() -> JobWatchConfig {
    let never = Duration::from_secs(3600);
    JobWatchConfig {
        tick: Duration::from_millis(10),
        nudge_after: never,
        crash_window: never,
        keep_done: never,
        project_wait: never,
    }
}

const SOON: Duration = Duration::from_millis(50);

struct Rig {
    dir: tempfile::TempDir,
    cli: Arc<FakeCli>,
    orch: Arc<Orchestrator>,
    server: McpServer,
    project: ProjectId,
}

/// A fake `claude -p`: its path.
fn router(dir: &std::path::Path) -> String {
    let answer = json!({ "project": "office", "kind": "lookup", "title": "Sample" }).to_string();
    let line = json!({
        "type": "result", "subtype": "success", "is_error": false, "result": answer,
    });
    let path = dir.join("router");
    std::fs::write(&path, format!("#!/bin/sh\necho '{line}'\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path.to_string_lossy().into_owned()
}

/// One run of Podium on the data in `dir`, with the project "webshop" open.
async fn run(
    dir: &std::path::Path,
    cli: &Arc<FakeCli>,
    config: JobWatchConfig,
) -> (Arc<Orchestrator>, McpServer, ProjectId) {
    LazyLock::force(&CONFIG);
    // A resumed agent may be killed right away without that session being
    // given up.
    let supervisor = SupervisorConfig {
        resume_failure_window: Duration::ZERO,
        ..SupervisorConfig::default()
    };
    let orch = Orchestrator::with_supervisor_config(supervisor)
        .with_adapters(AdapterRegistry::new(vec![cli.clone()]))
        .with_subagent_config(SubagentConfig {
            max_running: 1,
            report_grace: Duration::from_millis(20),
            linger: SOON,
            tick: Duration::from_millis(10),
            ..SubagentConfig::default()
        });
    orch.set_agent_settings_path(dir.join("agents.json"));
    orch.set_session_memory_path(dir.join("sessions.json"));
    orch.set_assistant_autonomy(AutonomyMode::Full).unwrap();
    orch.set_jobs_path(dir.join("jobs.json"));
    orch.configure_assistant(AssistantConfig {
        // Everything that names no project is work for the Front office.
        command: router(dir),
        cwd: Some(dir.to_path_buf()),
        data_dir: Some(dir.to_path_buf()),
    });
    orch.set_assistant_workspace(dir.join("assistant-workspace"))
        .unwrap();
    let orch = Arc::new(orch);
    let server = mcp::start(Arc::clone(&orch), dir.join("mcp"))
        .await
        .unwrap();
    orch.start_dispatcher();
    orch.watch_jobs(config);
    let project = orch.open_project(dir.join("webshop")).await.unwrap();
    (orch, server, project)
}

impl Rig {
    async fn new(config: JobWatchConfig) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("webshop")).unwrap();
        let cli = Arc::new(FakeCli {
            launches: Mutex::default(),
            stored: AtomicBool::new(true),
        });
        let (orch, server, project) = run(dir.path(), &cli, config).await;
        Self {
            dir,
            cli,
            orch,
            server,
            project,
        }
    }

    /// Quit Podium, change its jobs file, and start it again.
    async fn restart(&mut self, config: JobWatchConfig, change: impl Fn(&mut Value)) {
        self.orch.shutdown().await;
        self.server.stop();
        let file = self.dir.path().join("jobs.json");
        let mut jobs = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        change(&mut jobs);
        std::fs::write(&file, jobs.to_string()).unwrap();
        (self.orch, self.server, self.project) = run(self.dir.path(), &self.cli, config).await;
    }

    /// A job with its agent at work.
    async fn job(&self) -> (JobId, ProcessId) {
        let job = self
            .orch
            .job_create(
                "Fix the footer",
                Some(self.project),
                JobOrigin::You,
                Vec::new(),
            )
            .await
            .unwrap();
        (job.id, self.running(job.id).await)
    }

    /// A job without a project, whose agent may have to wait in line.
    async fn office_job(&self) -> (JobId, ProcessId) {
        let job = self
            .orch
            .job_create("Look up the notes", None, JobOrigin::You, Vec::new())
            .await
            .unwrap();
        let agent = |job: &Job| job.summary.agent.as_ref()?.process_id;
        (job.id, self.until(job.id, "no agent", agent).await)
    }

    /// The job's agent has another process than `before`, or none.
    async fn not_on(&self, id: JobId, before: ProcessId) -> Option<ProcessId> {
        self.until(id, "the same process", |job| {
            let process = job.summary.agent.as_ref()?.process_id;
            (process != Some(before)).then_some(process)
        })
        .await
    }

    fn get(&self, id: JobId) -> Job {
        self.orch.job_get(id).unwrap()
    }

    async fn until<T>(&self, id: JobId, what: &str, seen: impl Fn(&Job) -> Option<T>) -> T {
        for _ in 0..3000 {
            if let Some(found) = seen(&self.get(id)) {
                return found;
            }
            sleep(Duration::from_millis(10)).await;
        }
        let screens = self.orch.jobs_list().into_iter().map(|j| j.agent);
        panic!(
            "{what}: {:?} {:?}",
            self.get(id),
            screens.collect::<Vec<_>>()
        );
    }

    /// The job's agent, once it runs and its CLI is up.
    async fn running(&self, id: JobId) -> ProcessId {
        let process = self
            .until(id, "no running agent", |job| {
                let process = job.summary.agent.as_ref()?.process_id?;
                self.pid(process).map(|_| process)
            })
            .await;
        self.screen(process, ">").await;
        process
    }

    fn pid(&self, process: ProcessId) -> Option<u32> {
        match self.orch.process_info(process)?.status {
            ProcessStatus::Running { pid, .. } => Some(pid),
            _ => None,
        }
    }

    async fn state(&self, id: JobId, state: JobState) {
        let is = |job: &Job| (job.summary.state == state).then_some(());
        self.until(id, &format!("not {state:?}"), is).await;
    }

    async fn status_line(&self, id: JobId, text: &str) {
        let is = |job: &Job| (job.summary.status_line == text).then_some(());
        self.until(id, text, is).await;
    }

    async fn question(&self, id: JobId) -> JobQuestion {
        let question = |job: &Job| job.summary.question.clone();
        let question = self.until(id, "no question", question).await;
        assert_eq!(self.get(id).summary.state, JobState::NeedsYou);
        question
    }

    /// All it printed, once `needle` is in there.
    async fn screen(&self, process: ProcessId, needle: &str) -> String {
        self.screen_with(process, needle, 1).await
    }

    /// All it printed, once `needle` is in there `times` times.
    async fn screen_with(&self, process: ProcessId, needle: &str, times: usize) -> String {
        let mut text = String::new();
        for _ in 0..3000 {
            text = self.now(process).await;
            if count(&text, needle) >= times {
                return text;
            }
            sleep(Duration::from_millis(10)).await;
        }
        panic!("no {needle:?} in {text:?}");
    }

    /// Once the watch has looked at every agent as it is now. It shows that on
    /// `other`, another job at work: that it has a question, and by the time
    /// that is gone the look that saw it is over.
    async fn looked(&self, other: (JobId, ProcessId)) {
        let (id, process) = other;
        self.says(process, "waiting", Some("approve Bash"));
        self.question(id).await;
        self.says(process, "busy", None);
        self.state(id, JobState::Working).await;
    }

    async fn now(&self, process: ProcessId) -> String {
        self.orch
            .tail_text(process, usize::MAX)
            .await
            .unwrap_or_default()
    }

    /// Have the agent say what it is doing, since an hour ago.
    fn says(&self, process: ProcessId, status: &str, waiting_for: Option<&str>) {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let ms = |t: Duration| u64::try_from(t.as_millis()).unwrap();
        let session = json!({
            "startedAt": ms(now),
            "name": session_name(process),
            "status": status,
            "waitingFor": waiting_for,
            "statusUpdatedAt": ms(now - Duration::from_secs(3600)),
        });
        // Renamed into place: never read half.
        let file = status_file(process);
        std::fs::write(file.with_extension("tmp"), session.to_string()).unwrap();
        std::fs::rename(file.with_extension("tmp"), file).unwrap();
    }

    fn crash(&self, process: ProcessId) {
        let pid = self.pid(process).expect("a running agent").to_string();
        // Or the next run would be taken to be up already.
        std::fs::remove_file(status_file(process)).unwrap();
        let killed = std::process::Command::new("kill")
            .args(["-9", &pid])
            .status();
        assert!(killed.unwrap().success());
    }

    async fn stop_agent(&self, process: ProcessId) {
        self.orch.stop_process(process).await.unwrap();
        for _ in 0..3000 {
            let info = self.orch.process_info(process).unwrap();
            if matches!(info.status, ProcessStatus::Exited { .. }) {
                std::fs::remove_file(status_file(process)).unwrap();
                return;
            }
            sleep(Duration::from_millis(10)).await;
        }
        panic!("the agent never exited");
    }

    fn agents(&self) -> usize {
        self.orch.list_processes(None).len()
    }

    fn launches(&self) -> usize {
        self.cli.launches.lock().unwrap().len()
    }

    /// The agent calls a job tool.
    async fn calls(&self, process: ProcessId, tool: &str, args: Value) {
        let key = {
            let launches = self.cli.launches.lock().unwrap();
            let launch = launches.iter().find(|l| l.process == process).unwrap();
            launch.key.clone()
        };
        let init = json!({
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": { "name": "podium-test", "version": "0.0.0" },
        });
        let opened = post(&self.server, &key, "", "initialize", init).await;
        let session = opened
            .lines()
            .find_map(|line| {
                line.to_lowercase()
                    .strip_prefix("mcp-session-id: ")
                    .map(str::to_string)
            })
            .expect("a session");
        let args = json!({ "name": tool, "arguments": args });
        let answer = post(&self.server, &key, &session, "tools/call", args).await;
        assert!(answer.contains("\"result\""), "{answer}");
    }

    async fn stop(self) {
        self.orch.shutdown().await;
        self.server.stop();
    }
}

async fn post(server: &McpServer, key: &str, session: &str, method: &str, params: Value) -> String {
    let addr = server.url().strip_prefix("http://").unwrap();
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }).to_string();
    let session = match session {
        "" => String::new(),
        id => format!("Mcp-Session-Id: {id}\r\n"),
    };
    let request = format!(
        "POST /mcp HTTP/1.0\r\nHost: {addr}\r\nAuthorization: Bearer {}\r\n\
         {CALLER_HEADER}: {key}\r\n{session}Accept: application/json, text/event-stream\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        server.token(),
        body.len()
    );
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

fn count(text: &str, needle: &str) -> usize {
    text.matches(needle).count()
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
async fn two_messages_to_a_stopped_agent_bring_it_back_once() {
    let rig = Rig::new(config()).await;
    let (id, process) = rig.job().await;
    let before = rig.get(id).summary.agent.unwrap();
    rig.stop_agent(process).await;
    // On request, so not a crash.
    rig.status_line(id, STOPPED).await;
    assert_eq!(rig.get(id).summary.state, JobState::Working);
    assert_eq!(rig.get(id).summary.question, None);

    let (a, b) = tokio::join!(
        rig.orch.job_send(id, "alpha"),
        rig.orch.job_send(id, "beta")
    );
    a.and(b).unwrap();
    assert_eq!(rig.running(id).await, process);
    let text = rig.screen(process, "beta^M").await;
    assert!(text.contains(&format!("<--resume {process}>")), "{text:?}");
    assert_eq!((count(&text, "alpha^M"), count(&text, "beta^M")), (1, 1));
    // As they stand in the thread.
    let first = rig.get(id).thread[1].text.clone();
    let first_typed =
        text.find(&first) < text.find(if first == "alpha" { "beta" } else { "alpha" });
    assert!(first_typed, "{text:?}");
    // It was told to stop: only the messages say what to do now.
    assert_eq!(count(&text, CUT_OFF), 0);
    assert_eq!((rig.agents(), rig.launches()), (1, 1));
    let job = rig.get(id);
    assert_eq!(job.summary.agent, Some(before));
    assert_eq!(job.summary.status_line, "");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
async fn an_agent_that_is_gone_comes_back_on_its_session() {
    let rig = Rig::new(config()).await;
    let (id, first) = rig.job().await;
    let before = rig.get(id).summary.agent.unwrap();

    // Removed.
    rig.orch.remove_process(first).await.unwrap();
    assert_eq!(rig.get(id).summary.agent.unwrap().process_id, None);
    assert_eq!(rig.get(id).summary.status_line, STOPPED);
    rig.orch.job_send(id, "alpha").await.unwrap();
    let second = rig.running(id).await;
    assert_ne!(second, first);
    let text = rig.screen(second, "alpha^M").await;
    assert!(text.contains(&format!("<--resume {first}>")), "{text:?}");

    // With its project closed.
    rig.orch.close_project(rig.project).await.unwrap();
    assert_eq!(rig.get(id).summary.agent.unwrap().process_id, None);
    rig.orch.job_send(id, "beta").await.unwrap();
    let third = rig.running(id).await;
    let text = rig.screen(third, "beta^M").await;
    assert!(text.contains(&format!("<--resume {first}>")), "{text:?}");
    assert_eq!(count(&text, "alpha"), 0, "it heard that before");
    let agent = rig.get(id).summary.agent.unwrap();
    assert_eq!((agent.name, agent.color), (before.name, before.color));
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
async fn a_lost_session_is_replaced_by_an_agent_that_reads_the_thread() {
    let rig = Rig::new(config()).await;
    let (id, first) = rig.job().await;
    rig.calls(
        first,
        "job_done",
        json!({ "result": "The footer is fixed." }),
    )
    .await;
    rig.stop_agent(first).await;
    rig.cli.stored.store(false, Ordering::SeqCst);

    rig.orch
        .job_send(id, "Also in the dark theme")
        .await
        .unwrap();
    let second = rig.running(id).await;
    assert_ne!(second, first);
    let prompt = rig.cli.launches.lock().unwrap()[1].prompt.clone().unwrap();
    assert!(prompt.starts_with("Fix the footer\n"));
    for said in ["The footer is fixed.", "Also in the dark theme"] {
        assert_eq!(count(&prompt, said), 1, "{prompt}");
    }
    let job = rig.get(id);
    let said: Vec<_> = job
        .thread
        .iter()
        .filter(|e| e.from == ThreadFrom::Podium)
        .collect();
    assert_eq!(said.len(), 1);
    assert!(said[0].text.contains("a new agent took over"));
    // The old one is no longer in the list.
    rig.until(id, "two agents", |_| (rig.agents() == 1).then_some(()))
        .await;
    // It knows the message from its prompt.
    rig.orch.job_send(id, "gamma").await.unwrap();
    let text = rig.screen(second, "gamma^M").await;
    assert_eq!(count(&text, "dark theme"), 0);
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
async fn an_agent_that_cannot_start_again_becomes_a_question() {
    let rig = Rig::new(config()).await;
    let (id, process) = rig.job().await;
    rig.stop_agent(process).await;
    let root = rig.dir.path().join("webshop");
    std::fs::rename(&root, rig.dir.path().join("moved")).unwrap();
    rig.orch.job_send(id, "alpha").await.unwrap();
    let question = rig.question(id).await;
    assert!(question.text.contains("the project's folder is gone"));
    assert_eq!(
        (question.options.as_slice(), question.recommended),
        (&["Try again".to_string()][..], Some(0))
    );

    std::fs::rename(rig.dir.path().join("moved"), &root).unwrap();
    rig.orch
        .job_answer(id, question.id, "Try again")
        .await
        .unwrap();
    rig.running(id).await;
    let text = rig.screen(process, "alpha^M").await;
    assert_eq!(count(&text, "Try again"), 0, "that was for Podium");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
async fn a_reopened_job_has_its_agent_back_and_waiting() {
    let config = JobWatchConfig {
        nudge_after: SOON,
        ..config()
    };
    let rig = Rig::new(config).await;
    let (id, process) = rig.job().await;
    rig.calls(process, "job_done", json!({ "result": "Done." }))
        .await;
    rig.orch.job_seen(id).unwrap();
    rig.orch.remove_process(process).await.unwrap();

    rig.orch.job_reopen(id).await.unwrap();
    let process = rig.running(id).await;
    rig.says(process, "idle", None);
    sleep(Duration::from_millis(100)).await;
    let text = rig.now(process).await;
    assert!(text.ends_with('>'), "told something: {text:?}");
    let job = rig.get(id).summary;
    assert_eq!((job.state, job.question), (JobState::Working, None));
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "Claude Code's status is not read there")]
async fn a_prompt_in_the_terminal_is_a_question_until_it_is_answered() {
    let rig = Rig::new(config()).await;
    let (id, process) = rig.job().await;
    let other = rig.job().await;
    rig.says(process, "waiting", Some("approve Bash"));
    let question = rig.question(id).await;
    assert!(question.terminal);
    assert_eq!(question.text, "Wants permission to use Bash");
    assert_eq!(question.options, Vec::<String>::new());

    rig.says(process, "busy", None);
    rig.state(id, JobState::Working).await;
    assert_eq!(rig.get(id).summary.question, None);
    assert_eq!(rig.get(id).thread.len(), 1, "it leaves nothing");

    // Not while the user looks at the agent, nor about that same prompt
    // after they looked away.
    rig.orch.set_viewing(Some(process));
    rig.says(process, "waiting", Some("approve Bash"));
    rig.looked(other).await;
    rig.orch.set_viewing(None);
    rig.looked(other).await;
    assert_eq!(rig.get(id).summary.question, None);
    rig.says(process, "busy", None);
    rig.looked(other).await;

    // The agent's own question stays when a prompt opens, and is still the
    // one to answer when that is gone.
    let asks = async {
        let args = json!({ "question": "Cart or home?", "options": ["Cart", "Home"] });
        rig.calls(process, "job_ask", args).await;
    };
    let user = async {
        let own = rig.question(id).await;
        rig.says(process, "waiting", None);
        rig.looked(other).await;
        assert_eq!(rig.get(id).summary.question.as_ref(), Some(&own));
        rig.says(process, "busy", None);
        rig.looked(other).await;
        assert_eq!(rig.get(id).summary.question.as_ref(), Some(&own));
        assert!(rig.orch.is_waited_for(own.id));
        rig.orch.job_answer(id, own.id, "Cart").await.unwrap();
    };
    tokio::join!(asks, user);
    // The call had the answer, so it is not typed as well.
    assert_eq!(count(&rig.now(process).await, "Cart"), 0);
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "Claude Code's status is not read there")]
async fn an_agent_that_stops_without_a_result_is_told_once_and_then_the_user_is() {
    let config = JobWatchConfig {
        nudge_after: SOON,
        ..config()
    };
    let rig = Rig::new(config).await;
    let (id, process) = rig.job().await;
    // A command in the background is work.
    rig.says(process, "shell", None);
    sleep(Duration::from_millis(100)).await;
    assert_eq!(count(&rig.now(process).await, NUDGE), 0);

    rig.says(process, "idle", None);
    let question = rig.question(id).await;
    assert_eq!(question.text, "The agent stopped without a result.");
    assert!(question.terminal);
    let text = rig.screen(process, "^M").await;
    assert_eq!(count(&text, NUDGE), 1, "{text:?}");
    assert!(text.ends_with("^M"), "{text:?}");

    // The user goes on in the terminal: their turn, theirs to end.
    rig.orch.write_stdin(process, b"hm\r").await.unwrap();
    rig.says(process, "busy", None);
    rig.state(id, JobState::Working).await;
    rig.says(process, "idle", None);
    sleep(Duration::from_millis(100)).await;
    assert_eq!(count(&rig.now(process).await, NUDGE), 1);
    assert_eq!(rig.get(id).summary.question, None);

    // A new message, a new turn.
    rig.orch.job_send(id, "go on").await.unwrap();
    rig.question(id).await;
    let text = rig.screen_with(process, NUDGE, 2).await;
    assert_eq!(count(&text, NUDGE), 2, "{text:?}");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "Claude Code's status is not read there")]
async fn a_stopped_agent_that_is_started_again_owes_its_result_again() {
    let config = JobWatchConfig {
        nudge_after: SOON,
        ..config()
    };
    let rig = Rig::new(config).await;
    let (id, process) = rig.job().await;
    rig.says(process, "busy", None);
    rig.stop_agent(process).await;
    rig.status_line(id, STOPPED).await;
    // From its terminal, the sidebar, the desk or MCP: all come down to this.
    rig.orch.start_process(process).await.unwrap();
    rig.status_line(id, "").await;
    rig.screen(process, "<--resume").await;
    rig.says(process, "idle", None);
    let question = rig.question(id).await;
    assert_eq!(question.text, "The agent stopped without a result.");
    assert_eq!(count(&rig.screen(process, NUDGE).await, NUDGE), 1);

    // One that is finished owes nothing.
    rig.says(process, "busy", None);
    rig.calls(process, "job_done", json!({ "result": "Done." }))
        .await;
    for state in [JobState::Ready, JobState::Done] {
        rig.stop_agent(process).await;
        rig.orch.start_process(process).await.unwrap();
        // Or it says that it is busy after this.
        let up = |_: &Job| status_file(process).exists().then_some(());
        rig.until(id, "it is not up", up).await;
        rig.says(process, "idle", None);
        sleep(Duration::from_millis(100)).await;
        let job = rig.get(id).summary;
        assert_eq!((job.state, job.question), (state, None));
        assert_eq!(count(&rig.now(process).await, NUDGE), 1);
        rig.orch.job_seen(id).unwrap();
    }
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "Claude Code's status is not read there")]
async fn an_agent_the_user_stopped_hears_nothing_until_they_have_it_go_on() {
    let rig = Rig::new(config()).await;
    let (id, process) = rig.job().await;
    for (word, types) in [("APPLES", true), ("PEARS", false)] {
        // A message that has to wait for a prompt when they stop it.
        rig.says(process, "waiting", Some("approve Bash"));
        rig.question(id).await;
        rig.orch.job_send(id, word).await.unwrap();
        rig.orch.user_stop_process(process).await.unwrap();
        rig.status_line(id, STOPPED).await;
        std::fs::remove_file(status_file(process)).unwrap();
        // Another agent starts it.
        rig.orch.start_process(process).await.unwrap();
        let up = |_: &Job| status_file(process).exists().then_some(());
        rig.until(id, "it is not up", up).await;
        rig.says(process, "idle", None);
        // What is told in order would have come before this.
        let next = rig.orch.deliver(process, ThreadFrom::Podium, "PLUMS").await;
        assert_eq!(next.unwrap(), Delivery::Typed);
        let screen = rig.screen(process, "PLUMS^M").await;
        assert_eq!(count(&screen, word), 0, "{screen}");
        match types {
            true => {
                rig.orch.write_stdin(process, b"hm").await.unwrap();
                rig.orch.write_stdin(process, b"\r").await.unwrap();
            }
            false => {
                // Or the next run would be taken to be up already.
                std::fs::remove_file(status_file(process)).unwrap();
                rig.orch.user_restart_process(process).await.unwrap();
            }
        }
        rig.screen(process, &format!("{word}^M")).await;
    }
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "Claude Code's status is not read there")]
async fn a_result_during_the_nudge_counts() {
    let config = JobWatchConfig {
        nudge_after: SOON,
        ..config()
    };
    let rig = Rig::new(config).await;
    let (id, process) = rig.job().await;
    // Before it is typed: the user's draft holds it up.
    rig.says(process, "idle", None);
    rig.screen(process, NUDGE).await;
    rig.calls(process, "job_done", json!({ "result": "Done." }))
        .await;
    sleep(Duration::from_millis(100)).await;
    let job = rig.get(id).summary;
    assert_eq!((job.state, job.question), (JobState::Ready, None));

    // One that still waits to be typed is dropped.
    rig.says(process, "busy", None);
    rig.orch.job_send(id, "alpha").await.unwrap();
    rig.screen(process, "alpha^M").await;
    rig.says(process, "idle", None);
    rig.orch.write_stdin(process, b"draft").await.unwrap();
    sleep(Duration::from_millis(100)).await;
    rig.calls(process, "job_done", json!({ "result": "Done." }))
        .await;
    rig.orch.write_stdin(process, b"\x03").await.unwrap();
    rig.orch
        .deliver(process, ThreadFrom::You, "omega")
        .await
        .unwrap();
    let text = rig.screen(process, "omega^M").await;
    assert_eq!(count(&text, NUDGE), 1, "{text:?}");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
async fn a_crash_is_picked_up_once_and_then_asked_about() {
    let rig = Rig::new(config()).await;
    let (id, process) = rig.job().await;
    rig.crash(process);
    // While it is on its way back.
    rig.orch.job_send(id, "alpha").await.unwrap();
    rig.screen(process, "alpha^M").await;
    let text = rig.screen(process, CUT_OFF).await;
    assert!(text.contains("<--resume"), "{text:?}");
    assert_eq!((count(&text, CUT_OFF), count(&text, "alpha^M")), (1, 1));
    assert_eq!((rig.agents(), rig.launches()), (1, 1));
    assert_eq!(rig.get(id).summary.question, None);

    // Back by itself, and after the next one it is up to the user. The first
    // may have gone unseen: the message brought the agent back.
    let mut restarts = 0;
    loop {
        let before = rig.pid(process);
        rig.crash(process);
        let asked = rig
            .until(id, "neither back nor asked", |job| {
                let pid = rig.pid(process);
                let back = pid.is_some() && pid != before && status_file(process).exists();
                (back || job.summary.question.is_some()).then(|| job.summary.question.is_some())
            })
            .await;
        if asked {
            break;
        }
        rig.status_line(id, "Restarted after a crash").await;
        restarts += 1;
    }
    assert!(restarts <= 1);
    let question = rig.question(id).await;
    assert_eq!(
        (question.options.as_slice(), question.recommended),
        (&["Try again".to_string()][..], Some(0))
    );
    assert!(!question.terminal);
    assert_eq!(rig.pid(process), None);
    rig.orch
        .job_answer(id, question.id, "Try again")
        .await
        .unwrap();
    let text = rig.screen(process, CUT_OFF).await;
    assert_eq!(count(&text, "alpha"), count(&text, "alpha^M"));
    assert_eq!(rig.get(id).summary.state, JobState::Working);
    rig.stop().await;
}

/// The jobs file with the first job last changed `hours` ago.
fn aged(hours: i64) -> impl Fn(&mut Value) {
    move |jobs| {
        let at = chrono::Utc::now() - chrono::TimeDelta::hours(hours);
        jobs[0]["updatedAt"] = json!(at);
    }
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "Claude Code's status is not read there")]
async fn a_crash_after_the_result_does_not_lose_a_message() {
    let rig = Rig::new(config()).await;
    let (id, process) = rig.job().await;
    // It waits for a prompt while the agent hands in its result.
    rig.says(process, "waiting", Some("approve Bash"));
    rig.question(id).await;
    rig.orch.job_send(id, "And APPLES").await.unwrap();
    rig.calls(process, "job_done", json!({ "result": "Done." }))
        .await;
    rig.crash(process);
    rig.screen(process, "And APPLES^M").await;
    rig.state(id, JobState::Working).await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
async fn a_new_run_goes_on_with_the_work_of_the_last() {
    let mut rig = Rig::new(config()).await;
    rig.orch.set_agent_remember_sessions(true).unwrap();
    let (id, first) = rig.job().await;

    rig.restart(config(), aged(1)).await;
    let second = rig.running(id).await;
    assert_ne!(second, first);
    let text = rig.screen(second, "^M").await;
    assert!(text.contains(&format!("<--resume {first}>")), "{text:?}");
    assert_eq!(count(&text, CUT_OFF), 1);
    assert_eq!(rig.agents(), 1);

    // Podium crashed: nothing was remembered, the job still knows.
    let sessions = rig.dir.path().join("sessions.json");
    rig.restart(config(), |_| {
        let _ = std::fs::remove_file(&sessions);
    })
    .await;
    let third = rig.running(id).await;
    assert_eq!(count(&rig.screen(third, "^M").await, CUT_OFF), 1);
    assert_eq!(rig.agents(), 1);

    // Too long ago to go on unasked. The agent is back, and waits.
    rig.restart(config(), aged(13)).await;
    let question = rig.question(id).await;
    assert_eq!(
        question.text,
        "Podium was closed while this agent was working."
    );
    assert_eq!(
        (question.options.as_slice(), question.recommended),
        (&["Go on".to_string()][..], Some(0))
    );
    let fourth = rig.running(id).await;
    assert_eq!(count(&rig.now(fourth).await, CUT_OFF), 0);
    rig.orch.job_answer(id, question.id, "Go on").await.unwrap();
    let text = rig.screen(fourth, "^M").await;
    assert_eq!((count(&text, CUT_OFF), count(&text, "Go on^M")), (1, 0));
    assert_eq!(rig.agents(), 1);
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "Claude Code's status is not read there")]
async fn a_turn_in_the_terminal_answers_whether_to_go_on() {
    let mut rig = Rig::new(config()).await;
    rig.orch.set_agent_remember_sessions(true).unwrap();
    let (id, _) = rig.job().await;
    rig.restart(config(), aged(13)).await;
    rig.question(id).await;
    let agent = rig.running(id).await;
    rig.says(agent, "idle", None);
    // Typing is no turn yet.
    rig.orch.write_stdin(agent, b"Only the cart").await.unwrap();
    assert!(rig.get(id).summary.question.is_some());
    rig.orch.write_stdin(agent, b"\r").await.unwrap();
    let job = rig.get(id).summary;
    assert_eq!((job.question, job.state), (None, JobState::Working));
    // They said what to do, so Podium does not.
    let sent = rig.orch.job_send(id, "And PEARS").await;
    sent.unwrap();
    let text = rig.screen(agent, "And PEARS^M").await;
    assert_eq!(count(&text, CUT_OFF), 0, "{text:?}");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
async fn a_new_run_leaves_a_question_and_a_finished_job_as_they_were() {
    let mut rig = Rig::new(config()).await;
    rig.orch.set_agent_remember_sessions(true).unwrap();
    let (asks, first) = rig.job().await;
    let args = json!({ "question": "Cart or home?" });
    let (done, second) = rig.job().await;
    rig.calls(second, "job_done", json!({ "result": "Done." }))
        .await;
    rig.orch.job_seen(done).unwrap();
    let question = tokio::select! {
        () = rig.calls(first, "job_ask", args) => panic!("answered"),
        question = rig.question(asks) => question,
    };

    rig.restart(config(), |_| {}).await;
    assert_eq!(rig.get(asks).summary.question, Some(question.clone()));
    let agent = rig.running(asks).await;
    assert_eq!(rig.agents(), 1, "the finished one stays away");
    rig.orch
        .job_answer(asks, question.id, "Cart")
        .await
        .unwrap();
    let text = rig.screen(agent, "Cart^M").await;
    assert_eq!(count(&text, CUT_OFF), 0);
    // Until it is written to.
    rig.orch.job_send(done, "omega").await.unwrap();
    let agent = rig.running(done).await;
    let text = rig.screen(agent, "omega^M").await;
    assert!(text.contains(&format!("<--resume {second}>")), "{text:?}");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
async fn without_remembered_sessions_a_new_run_asks_first() {
    let mut rig = Rig::new(config()).await;
    let (id, _) = rig.job().await;
    rig.restart(config(), |_| {}).await;
    let question = rig.question(id).await;
    assert_eq!(question.options, ["Go on"]);
    assert_eq!(rig.agents(), 0);
    rig.orch.job_answer(id, question.id, "Go on").await.unwrap();
    let agent = rig.running(id).await;
    rig.screen(agent, CUT_OFF).await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "Claude Code's status is not read there")]
async fn the_agent_of_a_finished_job_goes_when_nobody_needs_it() {
    let config = JobWatchConfig {
        keep_done: SOON,
        ..config()
    };
    let rig = Rig::new(config).await;
    let (id, process) = rig.job().await;
    let other = rig.job().await;
    rig.calls(process, "job_done", json!({ "result": "Done." }))
        .await;
    rig.says(process, "idle", None);
    let stays = |why: &'static str| {
        let rig = &rig;
        async move {
            sleep(Duration::from_millis(100)).await;
            assert!(rig.pid(process).is_some(), "{why}");
        }
    };
    stays("the user did not see the result").await;
    rig.orch.set_viewing(Some(process));
    rig.orch.job_seen(id).unwrap();
    stays("it is on screen").await;
    rig.says(process, "shell", None);
    rig.looked(other).await;
    rig.orch.set_viewing(None);
    stays("a command runs in the background").await;
    rig.orch.write_stdin(process, b"wip").await.unwrap();
    rig.says(process, "idle", None);
    stays("there is a draft").await;

    rig.orch.write_stdin(process, b"\x03").await.unwrap();
    rig.until(id, "still there", |job| {
        let agent = job.summary.agent.as_ref().unwrap();
        agent.process_id.is_none().then_some(())
    })
    .await;
    assert_eq!(rig.agents(), 1, "only the other one is left");
    let job = rig.get(id).summary;
    assert_eq!((job.state, job.status_line.as_str()), (JobState::Done, ""));
    let agent = job.agent.unwrap();
    assert_eq!(agent.process_id, None);
    assert_eq!(agent.session_id, Some(process.to_string()));

    rig.orch.job_send(id, "alpha").await.unwrap();
    let back = rig.running(id).await;
    let text = rig.screen(back, "alpha^M").await;
    assert!(text.contains(&format!("<--resume {process}>")), "{text:?}");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
async fn an_office_agent_ends_with_its_result_and_comes_back_for_a_message() {
    let rig = Rig::new(config()).await;
    let (id, first) = rig.office_job().await;
    rig.running(id).await;
    rig.calls(first, "job_done", json!({ "result": "Two notes." }))
        .await;
    // Its row goes by itself, and the job knows.
    assert_eq!(rig.not_on(id, first).await, None);
    let job = rig.get(id).summary;
    assert_eq!((job.state, job.status_line.as_str()), (JobState::Ready, ""));

    rig.orch.job_send(id, "alpha").await.unwrap();
    let second = rig.running(id).await;
    let text = rig.screen(second, "alpha^M").await;
    assert!(text.contains(&format!("<--resume {first}>")), "{text:?}");
    assert_eq!(count(&text, CUT_OFF), 0);

    // One that waits on the old process is not lost with it.
    rig.orch.write_stdin(second, b"draft").await.unwrap();
    rig.orch.job_send(id, "beta").await.unwrap();
    rig.calls(second, "job_done", json!({ "result": "Three." }))
        .await;
    rig.until(id, "the message brought nobody back", |job| {
        let process = job.summary.agent.as_ref()?.process_id?;
        (process != second).then_some(())
    })
    .await;
    let third = rig.running(id).await;
    let text = rig.screen(third, "beta^M").await;
    assert_eq!((count(&text, "alpha"), count(&text, "beta")), (0, 1));
    rig.state(id, JobState::Working).await;

    // A crash.
    rig.crash(third);
    assert_ne!(rig.not_on(id, third).await, None);
    let fourth = rig.running(id).await;
    rig.screen(fourth, CUT_OFF).await;
    rig.status_line(id, "Restarted after a crash").await;

    // Nothing to go on with: a new one of the same kind, with the thread.
    rig.calls(fourth, "job_done", json!({ "result": "Four notes." }))
        .await;
    rig.cli.stored.store(false, Ordering::SeqCst);
    rig.orch.job_send(id, "gamma").await.unwrap();
    let fifth = rig.running(id).await;
    {
        let launches = rig.cli.launches.lock().unwrap();
        let last = launches.last().unwrap();
        assert_eq!(
            (last.process, last.kind),
            (fifth, Some(SubagentKind::Lookup))
        );
        let prompt = last.prompt.as_deref().unwrap();
        for said in ["Look up the notes", "alpha", "beta", "Four notes.", "gamma"] {
            assert_eq!(count(prompt, said), 1, "{said}: {prompt}");
        }
    }
    assert_eq!(rig.orch.helpers().len(), 1);
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
async fn a_message_for_an_agent_in_line_waits_with_it() {
    let rig = Rig::new(config()).await;
    let (first, running) = rig.office_job().await;
    rig.running(first).await;
    let (second, queued) = rig.office_job().await;
    assert!(rig
        .get(second)
        .summary
        .status_line
        .starts_with("Waiting in line"));
    rig.orch.job_send(second, "alpha").await.unwrap();
    let from = ThreadFrom::You;
    let outcome = rig.orch.deliver(queued, from, "beta").await.unwrap();
    assert_eq!(outcome, Delivery::Queued);

    // The first one ends, and has to wait for the second when it is back.
    rig.calls(running, "job_done", json!({ "result": "Done." }))
        .await;
    rig.orch.job_send(first, "gamma").await.unwrap();
    let text = rig.screen(queued, "beta^M").await;
    assert!(text.contains("alpha^Mbeta^M"), "{text:?}");
    assert_eq!(rig.running(second).await, queued);
    rig.calls(queued, "job_done", json!({ "result": "Done." }))
        .await;
    let back = rig.running(first).await;
    let text = rig.screen(back, "gamma^M").await;
    assert_eq!(count(&text, "gamma"), 1);
    assert_eq!(rig.get(first).summary.status_line, "");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "Claude Code's status is not read there")]
async fn an_office_agent_at_a_prompt_is_the_job_s_to_say() {
    let config = JobWatchConfig {
        nudge_after: SOON,
        ..config()
    };
    let rig = Rig::new(config).await;
    assert!(rig.orch.assistant_enabled());
    proactivity::spawn(
        &rig.orch,
        ProactivityConfig {
            tick: Duration::from_millis(10),
            ..ProactivityConfig::default()
        },
    );
    let (id, process) = rig.office_job().await;
    rig.running(id).await;
    rig.says(process, "waiting", Some("permission prompt"));
    let question = rig.question(id).await;
    assert!(question.terminal);
    assert_eq!(question.text, "Wants your permission to go on");

    // It ends its turn like any other.
    rig.says(process, "idle", None);
    rig.screen(process, NUDGE).await;
    rig.stop().await;
}

/// The whole way with the real CLI: a prompt, a crash and an agent that was
/// removed. It costs a few cents and marks its empty folder as trusted in
/// Claude Code's own config, so it only runs by hand:
/// `cargo test -p podium-core --test lifecycle -- --ignored --nocapture`
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real Claude Code session"]
async fn a_real_agent_still_knows_the_code_word() {
    // Started from inside a Claude Code session, the child would take itself
    // for a part of it.
    for (key, _) in std::env::vars() {
        let inherited = key.starts_with("CLAUDE") && key != "CLAUDE_CONFIG_DIR";
        if inherited || key == "AI_AGENT" {
            std::env::remove_var(key);
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("webshop");
    std::fs::create_dir(&root).unwrap();
    let args = "agents:\n  extra_args: [--model, haiku, --strict-mcp-config, --permission-mode, \
                default, --tools, Bash, --allowedTools, Bash(sleep 60)]\n";
    std::fs::write(root.join("podium.yml"), args).unwrap();
    let orch = Orchestrator::new();
    orch.set_agent_settings_path(dir.path().join("agents.json"));
    orch.set_jobs_path(dir.path().join("jobs.json"));
    orch.set_assistant_autonomy(AutonomyMode::Full).unwrap();
    let orch = Arc::new(orch);
    let server = mcp::start(Arc::clone(&orch), dir.path().join("mcp"))
        .await
        .unwrap();
    orch.start_dispatcher();
    orch.watch_jobs(JobWatchConfig::default());
    let project = orch.open_project(root).await.unwrap();
    let live = tokio::spawn(live(Arc::clone(&orch), project)).await;
    orch.shutdown().await;
    server.stop();
    live.unwrap();
}

#[cfg(unix)]
async fn live(orch: Arc<Orchestrator>, project: ProjectId) {
    let started = std::time::Instant::now();
    let process = |job: &Job| job.summary.agent.as_ref().and_then(|a| a.process_id);
    let show = |process: Option<ProcessId>| {
        let orch = Arc::clone(&orch);
        async move {
            let raw = match process {
                Some(process) => orch.tail_text(process, usize::MAX).await.ok(),
                None => None,
            };
            let text = strip_ansi_escapes::strip(raw.unwrap_or_default());
            String::from_utf8_lossy(&text).replace(char::is_whitespace, "")
        }
    };
    // Every look at the job, until it is as asked.
    let until = |id: JobId, what: &'static str, done: Box<dyn Fn(&Job) -> bool + Send>| {
        let orch = Arc::clone(&orch);
        async move {
            for _ in 0..900 {
                let job = orch.job_get(id).unwrap();
                if done(&job) {
                    println!("{:>4} s  {what}", started.elapsed().as_secs());
                    return job;
                }
                sleep(Duration::from_millis(200)).await;
            }
            let job = orch.job_get(id).unwrap();
            println!("{}", show(process(&job)).await);
            panic!("not seen: {what}: {job:?}");
        }
    };
    let ready = |job: &Job| job.summary.state == JobState::Ready;
    let at_prompt = |job: &Job| job.summary.question.as_ref().is_some_and(|q| q.terminal);

    let request = "The code word is APRICOT. Keep it to yourself for now. Run the Bash command \
                   `touch sample.txt` and then call job_done with the result TOUCHED.";
    let id = orch
        .job_create(request, Some(project), JobOrigin::You, Vec::new())
        .await
        .unwrap()
        .id;
    // The folder it may not trust, and the command that needs a yes.
    let mut prompts = Vec::new();
    loop {
        let job = until(
            id,
            "a prompt or a result",
            Box::new(move |j| at_prompt(j) || ready(j)),
        )
        .await;
        let Some(question) = job.summary.question.clone() else {
            break;
        };
        println!("        {:?}", question.text);
        prompts.push(question.text);
        assert!(prompts.len() < 5, "{prompts:?}");
        let agent = process(&job).unwrap();
        println!("        {:?}", orch.output_activity().get(&agent));
        sleep(Duration::from_secs(2)).await;
        // Whether to trust the folder starts at "No, exit".
        let screen = show(Some(agent)).await;
        println!("        {}", &screen[screen.rfind('❯').unwrap_or(0)..]);
        if screen
            .rsplit('❯')
            .next()
            .is_some_and(|at| at.starts_with("No"))
        {
            orch.write_stdin(agent, b"\x1b[B").await.unwrap();
            sleep(Duration::from_millis(500)).await;
        }
        orch.write_stdin(agent, b"\r").await.unwrap();
        until(id, "the prompt is gone", Box::new(move |j| !at_prompt(j))).await;
    }
    assert!(!prompts.is_empty());

    let ask = "Run the Bash command `sleep 60` in the foreground, once. When you were cut off, do \
               not run it again. Then call job_done with only the code word as the result.";
    orch.job_send(id, ask).await.unwrap();
    let first = process(&orch.job_get(id).unwrap()).unwrap();
    // Some way into its turn.
    for _ in 0..200 {
        let activity = orch.output_activity().remove(&first).unwrap();
        let busy = activity.state == Some(podium_core::activity::ReportedState::Working);
        if busy && activity.state_ms > Some(8000) {
            break;
        }
        sleep(Duration::from_millis(200)).await;
    }
    let pid = match orch.process_info(first).unwrap().status {
        ProcessStatus::Running { pid, .. } => pid,
        status => panic!("{status:?}"),
    };
    println!("{:>4} s  killed", started.elapsed().as_secs());
    let killed = std::process::Command::new("kill")
        .args(["-9", "--", &format!("-{pid}")])
        .status();
    assert!(killed.unwrap().success());
    let restarted = |job: &Job| job.summary.status_line == "Restarted after a crash";
    until(id, "restarted", Box::new(restarted)).await;
    let knows = |job: &Job| {
        let last = job.thread.last().unwrap();
        job.summary.state == JobState::Ready
            && last.from == ThreadFrom::Agent
            && last.text.contains("APRICOT")
    };
    until(id, "the code word, after the crash", Box::new(knows)).await;

    // Gone altogether.
    orch.remove_process(first).await.unwrap();
    let ask = "Call job_done with the code word again, and nothing else.";
    orch.job_send(id, ask).await.unwrap();
    let job = until(id, "the code word, on the session", Box::new(knows)).await;
    assert_ne!(process(&job), Some(first));
    assert!(!job
        .thread
        .iter()
        .any(|e| e.text.contains("a new agent took over")));
}
