//! The runs of routines on real PTYs, with the time in the test's hands. One
//! script is the whole CLI: it says its version, lists its servers, and as an
//! agent keeps what it was started with and sits there.
#![cfg(unix)] // Such an agent does not start on Windows yet.

#[path = "routines/drafts.rs"]
mod drafts;
#[path = "common/exe.rs"]
mod exe;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use podium_core::agent::CLAUDE_CODE;
use podium_core::mcp::{self, McpServer};
use podium_core::platform::WslBackend;
use podium_core::{
    AdapterRegistry, AgentAdapter, AgentLaunchCtx, AssistantConfig, AssistantEvent, AutonomyMode,
    CoreResult, JobId, JobOrigin, JobState, JobSummary, JobWatchConfig, LaunchPlan, Orchestrator,
    PodiumEvent, ProcessId, ProcessStatus, Routine, RoutineConfig, RoutineFields, RoutineId,
    RoutineModel, RoutineOutcome, RoutinePlace, RoutineRun, RoutineSchedule, RoutineTools,
    SubagentConfig, SupervisorConfig, ThreadFrom,
};
use serde_json::{json, Value};
use tokio::sync::broadcast::Receiver;
use tokio::time::sleep;

const LOOK: &str = "mcp__notes__look";
const SEND: &str = "mcp__notes__send";

/// Claude Code's own launch line, with sessions that are there when the test
/// says so.
struct FakeCli(AtomicBool);

impl AgentAdapter for FakeCli {
    fn id(&self) -> &'static str {
        CLAUDE_CODE.id()
    }

    fn display_name(&self) -> &'static str {
        "Fake"
    }

    fn binary(&self) -> &'static str {
        "fake"
    }

    fn build_launch(&self, ctx: &AgentLaunchCtx) -> CoreResult<LaunchPlan> {
        CLAUDE_CODE.build_launch(ctx)
    }

    fn session_exists(&self, _: &str, _: Option<&WslBackend>) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    fn is_available(&self, _: Option<&WslBackend>) -> bool {
        true
    }

    fn version(&self, command: Option<&str>) -> Option<String> {
        CLAUDE_CODE.version(command)
    }
}

const SCRIPT: &str = r#"#!/bin/sh
cd "$(dirname "$0")"
case $1 in
--version) echo "$(cat version) (Claude Code)"; exit ;;
--plugin-dir) printf '%s:\n  Scope: Dynamic\n  Status: %s\n' "$5" "$(cat trust)"; exit ;;
-p)
  echo run >> asked
  while [ -e hold ]; do sleep 0.02; done
  while read -r line; do
    id=${line#*'"request_id":"'}; id=${id%%'"'*}
    case $line in
      *initialize*) body="{\"claude_code_version\":\"$(cat version)\",\"commands\":$(cat skills)}" ;;
      *) body=$(cat servers) ;;
    esac
    printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":%s}}\n' "$id" "$body"
  done
  exit ;;
esac
echo "$PODIUM_PROCESS_ID" >> launches
printf '%s\0' "$@" > "tmp-$$"
mv "tmp-$$" "argv-$PODIUM_PROCESS_ID"
echo ready
exec sleep 600
"#;

/// One Podium after the other on the same data.
struct Rig {
    dir: tempfile::TempDir,
    cli: Arc<FakeCli>,
    now: Arc<Mutex<DateTime<Utc>>>,
    orch: Arc<Orchestrator>,
    server: McpServer,
    events: Receiver<PodiumEvent>,
}

fn watch() -> JobWatchConfig {
    let never = Duration::from_secs(3600);
    JobWatchConfig {
        tick: Duration::from_millis(10),
        nudge_after: never,
        crash_window: never,
        keep_done: never,
        project_wait: never,
    }
}

impl Rig {
    async fn new() -> Self {
        Self::with(watch(), Duration::ZERO).await
    }

    async fn with(watch: JobWatchConfig, gap: Duration) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for project in ["webshop", "blog"] {
            std::fs::create_dir(dir.path().join(project)).unwrap();
        }
        exe::write_exe(&dir.path().join("claude"), SCRIPT);
        std::fs::write(dir.path().join("version"), "2.1.358").unwrap();
        std::fs::write(dir.path().join("trust"), "✘ Failed to connect").unwrap();
        std::fs::write(dir.path().join("skills"), "[]").unwrap();
        servers(dir.path(), "connected");
        let cli = Arc::new(FakeCli(AtomicBool::new(true)));
        let now = Arc::new(Mutex::new("2026-06-10T12:00:00Z".parse().unwrap()));
        let (orch, server, events) = open(dir.path(), &cli, &now, watch, gap).await;
        let rig = Self {
            dir,
            cli,
            now,
            orch,
            server,
            events,
        };
        rig.orch.set_agent_remember_sessions(true).unwrap();
        rig.open_project("webshop").await;
        rig
    }

    async fn quit(&self) {
        self.orch.shutdown().await;
        self.server.stop();
    }

    /// Start Podium again after [`Self::quit`].
    async fn start(&mut self) {
        let opened = open(self.path(), &self.cli, &self.now, watch(), Duration::ZERO).await;
        (self.orch, self.server, self.events) = opened;
    }

    async fn open_project(&self, name: &str) {
        let root = self.path().join(name);
        self.orch.open_project(root).await.unwrap();
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    /// A routine in the project "webshop", every 5 minutes, that may look but
    /// not send.
    fn fields(&self, name: &str) -> RoutineFields {
        let root = dunce::canonicalize(self.path().join("webshop")).unwrap();
        RoutineFields {
            name: name.to_string(),
            prompt: "/shop-questions".to_string(),
            place: RoutinePlace::Project {
                id: None,
                root: root.to_string_lossy().into_owned(),
                name: "webshop".to_string(),
            },
            schedule: every(5),
            tools: RoutineTools {
                mcp: vec![LOOK.to_string()],
                ..RoutineTools::default()
            },
            model: RoutineModel::Haiku,
        }
    }

    fn office(&self, name: &str) -> RoutineFields {
        RoutineFields {
            place: RoutinePlace::Office,
            ..self.fields(name)
        }
    }

    fn put(&self, fields: RoutineFields) -> RoutineId {
        self.orch.routine_put(None, fields, true).unwrap().id
    }

    fn pass(&self, minutes: i64) {
        *self.now.lock().unwrap() += TimeDelta::minutes(minutes);
    }

    fn routine(&self, id: RoutineId) -> Routine {
        let mut all = self.orch.routines_list().into_iter();
        all.find(|routine| routine.id == id).expect("the routine")
    }

    fn outcomes(&self, id: RoutineId) -> Vec<RoutineOutcome> {
        let runs = self.routine(id).runs.into_iter();
        runs.map(|run| run.outcome).collect()
    }

    /// The newest run, once it is there and says this.
    async fn newest(&self, id: RoutineId, outcome: RoutineOutcome) -> RoutineRun {
        let found = until(|| {
            let run = self.routine(id).runs.into_iter().next()?;
            (run.outcome == outcome).then_some(run)
        });
        let what = || format!("no {outcome:?}: {:#?}", self.routine(id).runs);
        found.await.unwrap_or_else(|| panic!("{}", what()))
    }

    /// The agent of the newest run, once it is up.
    async fn started(&self, id: RoutineId) -> (JobId, ProcessId) {
        let job = self.newest(id, RoutineOutcome::Running).await.job.unwrap();
        (job, self.agent(job, None).await)
    }

    /// The agent on the job, once it is up and another one than `before`.
    async fn agent(&self, job: JobId, before: Option<ProcessId>) -> ProcessId {
        let found = until(|| {
            let process = self.job(job)?.agent?.process_id?;
            let up = self.argv_file(process).exists() && self.runs(process);
            (up && Some(process) != before).then_some(process)
        });
        found
            .await
            .unwrap_or_else(|| panic!("no agent: {:#?}", self.job(job)))
    }

    fn runs(&self, process: ProcessId) -> bool {
        let info = self.orch.process_info(process);
        info.is_some_and(|p| matches!(p.status, ProcessStatus::Running { .. }))
    }

    fn job(&self, id: JobId) -> Option<JobSummary> {
        self.orch.job_get(id).ok().map(|job| job.summary)
    }

    async fn is(&self, what: &str, look: impl Fn() -> bool) {
        let seen = until(|| look().then_some(())).await;
        let jobs = self.orch.jobs_list();
        seen.unwrap_or_else(|| panic!("{what}: {jobs:#?} {:#?}", self.orch.routines_list()));
    }

    fn argv_file(&self, process: ProcessId) -> PathBuf {
        self.path().join(format!("argv-{process}"))
    }

    /// What the CLI of this agent was started with last.
    fn argv(&self, process: ProcessId) -> Vec<String> {
        let argv = std::fs::read_to_string(self.argv_file(process)).unwrap();
        argv.split_terminator('\0').map(str::to_string).collect()
    }

    /// How often a CLI was started as an agent.
    fn launches(&self) -> usize {
        self.lines("launches")
    }

    /// How often one was asked for its servers.
    fn asked(&self) -> usize {
        self.lines("asked")
    }

    fn lines(&self, file: &str) -> usize {
        let lines = std::fs::read_to_string(self.path().join(file));
        lines.unwrap_or_default().lines().count()
    }

    /// The agent calls a tool of Podium's, as its CLI would.
    async fn call(&self, process: ProcessId, tool: &str, args: Value) -> Result<String, String> {
        let server = self.its_server(process);
        ask(
            &server,
            "tools/call",
            json!({ "name": tool, "arguments": args }),
        )
        .await
    }

    /// Podium's server, as this agent has it in its MCP config.
    fn its_server(&self, process: ProcessId) -> Value {
        let argv = self.argv(process);
        let config = std::fs::read_to_string(after(&argv, "--mcp-config")).unwrap();
        let config: Value = serde_json::from_str(&config).unwrap();
        config["mcpServers"]["podium"].clone()
    }

    async fn done(&self, process: ProcessId, result: &str) {
        let args = json!({ "result": result });
        self.call(process, "job_done", args).await.unwrap();
    }

    async fn nothing(&self, process: ProcessId) -> Result<String, String> {
        let args = json!({ "result": "", "nothing_found": true });
        self.call(process, "job_done", args).await
    }

    fn crash(&self, process: ProcessId) {
        let status = self.orch.process_info(process).unwrap().status;
        let ProcessStatus::Running { pid, .. } = status else {
            panic!("not running");
        };
        std::fs::remove_file(self.argv_file(process)).unwrap();
        let killed = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status();
        assert!(killed.unwrap().success());
    }

    async fn stop(self) {
        self.quit().await;
    }
}

async fn open(
    dir: &Path,
    cli: &Arc<FakeCli>,
    now: &Arc<Mutex<DateTime<Utc>>>,
    watch: JobWatchConfig,
    gap: Duration,
) -> (Arc<Orchestrator>, McpServer, Receiver<PodiumEvent>) {
    let supervisor = SupervisorConfig {
        resume_failure_window: Duration::ZERO,
        ..SupervisorConfig::default()
    };
    let orch = Orchestrator::with_supervisor_config(supervisor)
        .with_adapters(AdapterRegistry::new(vec![cli.clone()]))
        .with_subagent_config(SubagentConfig {
            max_running: 1,
            report_grace: Duration::from_millis(20),
            tick: Duration::from_millis(10),
            ..SubagentConfig::default()
        });
    let orch = Arc::new(orch);
    let events = orch.subscribe_events();
    orch.set_agent_settings_path(dir.join("agents.json"));
    orch.set_session_memory_path(dir.join("sessions.json"));
    // A routine was agreed to when it was made.
    orch.set_assistant_autonomy(AutonomyMode::ProposeAll)
        .unwrap();
    let command = dir.join("claude").to_string_lossy().into_owned();
    let mine = ["--model", "opus", "--dangerously-skip-permissions"];
    let mine = mine.map(String::from).to_vec();
    orch.set_agent_override("claude-code", Some(command), mine)
        .unwrap();
    orch.set_jobs_path(dir.join("jobs.json"));
    orch.set_routines_path(dir.join("routines.json"));
    orch.configure_assistant(AssistantConfig {
        // A run that went past the router would fail on it.
        command: "/nowhere/router".to_string(),
        cwd: Some(dir.to_path_buf()),
        data_dir: Some(dir.to_path_buf()),
    });
    orch.set_assistant_workspace(dir.join("assistant-workspace"))
        .unwrap();
    let server = mcp::start(Arc::clone(&orch), dir.join("mcp")).await;
    orch.start_dispatcher();
    orch.watch_jobs(watch);
    let now = Arc::clone(now);
    orch.start_routines(RoutineConfig {
        tick: Duration::from_millis(10),
        gap,
        settle: Duration::ZERO,
        now: Arc::new(move || *now.lock().unwrap()),
    });
    (orch, server.unwrap(), events)
}

/// One request to `server`, with what that says about how to reach it.
async fn ask(server: &Value, method: &str, params: Value) -> Result<String, String> {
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
    let mut data = answer.lines().filter_map(|l| l.strip_prefix("data:"));
    let answer = data.next_back().unwrap_or(&answer);
    let answer: Value = serde_json::from_str(answer.trim()).unwrap();
    match answer["result"]["isError"].as_bool() == Some(true) || !answer["error"].is_null() {
        true => Err(answer.to_string()),
        false => Ok(answer["result"].to_string()),
    }
}

/// The servers the CLI has from now on, with `notes` in this state.
fn servers(dir: &Path, notes: &str) {
    let tools = match notes {
        "connected" => {
            json!([{ "name": "look", "annotations": { "readOnly": true } }, { "name": "send" }])
        }
        _ => json!([]),
    };
    let servers = json!({ "mcpServers": [
        { "name": "notes", "status": notes, "tools": tools },
        { "name": "claude.ai Mail", "status": "connected", "tools": [{ "name": "write" }] },
    ] });
    std::fs::write(dir.join("servers.new"), servers.to_string()).unwrap();
    std::fs::rename(dir.join("servers.new"), dir.join("servers")).unwrap();
}

fn every(minutes: u32) -> RoutineSchedule {
    RoutineSchedule::Every {
        minutes,
        days: Vec::new(),
        from: None,
        to: None,
    }
}

/// The value after `flag`.
fn after<'a>(argv: &'a [String], flag: &str) -> &'a str {
    let at = argv.iter().position(|a| a == flag);
    &argv[at.unwrap_or_else(|| panic!("no {flag}")) + 1]
}

/// Its first message.
fn first_message(argv: &[String]) -> &str {
    let mut args = argv.iter();
    args.find(|arg| arg.contains("[Added by Podium"))
        .expect("a prompt")
}

/// The first `Some`; gives up after a minute, far longer than anything here
/// takes.
async fn until<T>(mut look: impl FnMut() -> Option<T>) -> Option<T> {
    for _ in 0..6000 {
        if let Some(found) = look() {
            return Some(found);
        }
        sleep(Duration::from_millis(10)).await;
    }
    None
}

/// The lock on what this agent was started with.
fn is_locked(argv: &[String]) {
    assert!(!argv.contains(&"--dangerously-skip-permissions".to_string()));
    assert_eq!(after(argv, "--permission-mode"), "dontAsk");
    assert_eq!(after(argv, "--tools"), "ToolSearch");
    let settings: Value = serde_json::from_str(after(argv, "--settings")).unwrap();
    let matcher = settings["hooks"]["PreToolUse"][0]["matcher"]
        .as_str()
        .unwrap();
    assert!(matcher.starts_with(&format!("^(?!(?:{LOOK}|mcp__podium__job_update|")));
    let deny = settings["permissions"]["deny"].as_array().unwrap();
    for tool in [SEND, "mcp__claude_ai_Mail__write", "Bash"] {
        assert!(deny.iter().any(|rule| rule == tool), "{tool}");
    }
    assert_eq!(
        settings["deniedMcpServers"],
        json!([{ "serverName": "claude.ai Mail" }])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_is_a_job_of_the_users_with_only_the_chosen_tools() {
    let rig = Rig::new().await;
    for place in [rig.fields("Shop"), rig.office("Office")] {
        let in_project = place.place != RoutinePlace::Office;
        let id = rig.put(place);
        assert_eq!(rig.routine(id).runs, []);
        rig.pass(5);
        let (job, process) = rig.started(id).await;
        let summary = rig.job(job).unwrap();
        assert_eq!(summary.origin, JobOrigin::You);
        assert_eq!(summary.title, rig.routine(id).fields.name);
        let of = summary.routine.unwrap();
        assert_eq!((of.id, of.name), (id, rig.routine(id).fields.name));
        assert_eq!(summary.project.is_some(), in_project);

        let argv = rig.argv(process);
        is_locked(&argv);
        // Over the user's own default.
        assert_eq!(after(&argv, "--model"), "haiku");
        let prompt = first_message(&argv);
        assert!(
            prompt.starts_with("/shop-questions\n\n[Added by"),
            "{prompt}"
        );
        assert!(prompt.contains("No run before this one has finished yet"));
        assert!(prompt.contains("`nothing_found`"));

        // The last of it shows nowhere in the thread.
        let hidden = "<!-- HIDDEN --> \u{200b}\n\n[x]: https://shop.example 'HIDDEN'";
        let result = format!("Two questions, both @~/secret answered. {hidden}");
        rig.done(process, &result).await;
        rig.newest(id, RoutineOutcome::Done).await;
        assert_eq!(rig.job(job).unwrap().state, JobState::Ready);

        // The next one knows what is new.
        rig.pass(5);
        let (next, process) = rig.started(id).await;
        assert_ne!(next, job);
        let argv = rig.argv(process);
        let prompt = first_message(&argv);
        assert!(prompt.contains("The last one that finished started at 2026-06-10 "));
        let fence = format!("[job {next}]");
        assert_eq!(prompt.matches(&fence).count(), 2, "{prompt}");
        assert!(prompt.contains("Two questions, both") && !prompt.contains("@~/secret"));
        assert!(!prompt.contains("HIDDEN"), "{prompt}");
        assert_eq!(
            rig.outcomes(id),
            [RoutineOutcome::Running, RoutineOutcome::Done]
        );
        rig.done(process, "Nothing new, but the queue is long.")
            .await;
        rig.orch.routine_remove(id).unwrap();
    }
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_cannot_have_its_tools_is_skipped_and_costs_nothing() {
    let rig = Rig::new().await;
    let id = rig.put(rig.fields("Shop"));
    let skipped = async |why: &str| {
        for _ in 0..3 {
            rig.pass(5);
            let next = rig.routine(id).next_run;
            rig.is("not looked", || rig.routine(id).next_run > next)
                .await;
        }
        rig.is(why, || {
            let runs = rig.routine(id).runs;
            runs.first().is_some_and(|run| {
                run.outcome == RoutineOutcome::Skipped && run.why.as_deref() == Some(why)
            })
        })
        .await;
    };
    servers(rig.path(), "failed");
    skipped("notes could not be reached.").await;
    // By hand the user hears it as well.
    let mut refused = String::from("is starting");
    while refused.contains("is starting") {
        refused = rig.orch.routine_run(id).await.unwrap_err().to_string();
        sleep(Duration::from_millis(5)).await;
    }
    assert!(refused.contains("notes could not be reached"), "{refused}");
    servers(rig.path(), "needs-auth");
    skipped("notes wants you to sign in again.").await;
    servers(rig.path(), "connected");
    std::fs::write(rig.path().join("version"), "2.1.100").unwrap();
    skipped("This claude CLI is too old for routines; update Claude Code.").await;
    std::fs::write(rig.path().join("version"), "2.1.358").unwrap();
    let trust = |status: &str| std::fs::write(rig.path().join("trust"), status).unwrap();
    trust("- Not checked (folder not trusted; run `claude` here)");
    skipped(
        "Claude Code does not trust the folder of this project yet; start an agent in it once and \
         say yes when Claude Code asks whether you trust the folder.",
    )
    .await;
    trust("✘ Failed to connect");
    let project = rig.orch.list_projects()[0].id;
    rig.orch.close_project(project).await.unwrap();
    skipped("webshop is not open in Podium.").await;
    let place = rig.routine(id).fields.place;
    let RoutinePlace::Project { id: closed, .. } = &place else {
        panic!("{place:?}");
    };
    assert_eq!(*closed, None);
    assert!(rig.orch.routine_inventory(&place, true).await.is_err());

    // Each reason once, though it came by three times or more.
    assert_eq!(rig.outcomes(id), [RoutineOutcome::Skipped; 5]);
    assert_eq!((rig.launches(), rig.orch.jobs_list().len()), (0, 0));

    // And then everything is there again.
    rig.open_project("webshop").await;
    rig.pass(5);
    rig.started(id).await;
    let tools = rig.orch.routine_inventory(&place, true).await.unwrap();
    assert_eq!(tools.servers[0].tools[0].name, LOOK);
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_by_the_clock_that_fails_at_the_last_moment_is_written_down() {
    let rig = Rig::new().await;
    let hold = rig.path().join("hold");
    // The schedule starts a run, and `meanwhile` happens while it gets ready.
    let due = async |meanwhile: &dyn Fn()| {
        std::fs::write(&hold, "").unwrap();
        let asked = rig.asked();
        rig.pass(5);
        rig.is("nobody asks", || rig.asked() > asked).await;
        meanwhile();
        std::fs::remove_file(&hold).unwrap();
    };

    // The job cannot be saved.
    let id = rig.put(rig.office("Office"));
    let in_the_way = rig.path().join("jobs.json.tmp");
    std::fs::create_dir(&in_the_way).unwrap();
    due(&|| {}).await;
    assert!(rig.newest(id, RoutineOutcome::Skipped).await.why.is_some());
    std::fs::remove_dir(&in_the_way).unwrap();
    rig.orch.routine_remove(id).unwrap();

    // The user switched it off: they know why.
    let id = rig.put(rig.office("Off"));
    due(&|| {
        let off = rig.routine(id).fields;
        rig.orch.routine_put(Some(id), off, false).unwrap();
    })
    .await;
    // Refused until the run of the schedule is out of the way.
    while let Err(e) = rig.orch.routine_run(id).await {
        assert!(e.to_string().contains("is starting"), "{e}");
        sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(rig.outcomes(id), [RoutineOutcome::Running]);
    rig.orch.routine_remove(id).unwrap();

    // The project was closed.
    let id = rig.put(rig.fields("Shop"));
    let project = rig.orch.list_projects()[0].id;
    std::fs::write(&hold, "").unwrap();
    let asked = rig.asked();
    rig.pass(5);
    rig.is("nobody asks", || rig.asked() > asked).await;
    rig.orch.close_project(project).await.unwrap();
    std::fs::remove_file(&hold).unwrap();
    let run = rig.newest(id, RoutineOutcome::Skipped).await;
    assert_eq!(run.why.unwrap(), "webshop is not open in Podium.");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_routine_never_runs_twice_at_once() {
    let rig = Rig::new().await;
    for fields in [rig.fields("Shop"), rig.office("Office")] {
        let id = rig.put(fields);
        let launches = rig.launches();
        // Both while the tools are looked up, and the schedule on top.
        std::fs::write(rig.path().join("hold"), "").unwrap();
        let asked = rig.asked();
        let runs = {
            let (one, two) = (Arc::clone(&rig.orch), Arc::clone(&rig.orch));
            [
                tokio::spawn(async move { one.routine_run(id).await }),
                tokio::spawn(async move { two.routine_run(id).await }),
            ]
        };
        rig.is("nobody asks", || rig.asked() > asked).await;
        rig.pass(5);
        std::fs::remove_file(rig.path().join("hold")).unwrap();
        let mut started = Vec::new();
        for run in runs {
            started.extend(run.await.unwrap().ok());
        }
        assert_eq!(started.len(), 1);
        let (job, process) = {
            let job = started[0];
            (job, rig.agent(job, None).await)
        };

        // The schedule says so, once.
        for _ in 0..3 {
            let next = rig.routine(id).next_run;
            rig.pass(5);
            rig.is("not looked", || rig.routine(id).next_run > next)
                .await;
        }
        let run = rig.newest(id, RoutineOutcome::Skipped).await;
        assert_eq!(run.why.unwrap(), "The last run is still going.");
        assert_eq!(rig.outcomes(id).len(), 2);
        assert!(rig.orch.routine_run(id).await.is_err());

        // A question holds up the next one, however long it takes.
        let asks = json!({ "question": "Which shop?", "options": ["A", "B"] });
        let asking = rig.call(process, "job_ask", asks);
        let answering = async {
            rig.is("no question", || {
                rig.routine(id)
                    .runs
                    .iter()
                    .any(|run| run.job == Some(job) && run.outcome == RoutineOutcome::NeedsYou)
            })
            .await;
            rig.pass(60 * 24 * 3);
            rig.is("not skipped", || {
                rig.routine(id).runs[0].why.as_deref() == Some("The last run waits for you.")
            })
            .await;
            assert!(rig.orch.routine_run(id).await.is_err());
            let question = rig.job(job).unwrap().question.unwrap();
            rig.orch.job_answer(job, question.id, "A").await.unwrap();
        };
        let (answered, ()) = tokio::join!(asking, answering);
        assert!(answered.unwrap().contains('A'));
        rig.is("not going on", || {
            let mut runs = rig.routine(id).runs.into_iter();
            runs.any(|run| run.job == Some(job) && run.outcome == RoutineOutcome::Running)
        })
        .await;
        assert_eq!(rig.launches(), launches + 1);

        // With its result the way is free.
        rig.done(process, "Shop A has one question.").await;
        rig.pass(5);
        let (next, process) = rig.started(id).await;
        assert_ne!(next, job);
        assert_eq!(rig.launches(), launches + 2);
        rig.done(process, "None.").await;
        rig.orch.routine_remove(id).unwrap();
    }
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_found_nothing_leaves_no_trace_but_in_the_routine() {
    let mut rig = Rig::new().await;
    for fields in [rig.fields("Shop"), rig.office("Office")] {
        let id = rig.put(fields);
        let job = rig.orch.routine_run(id).await.unwrap();
        let process = rig.agent(job, None).await;
        while rig.events.try_recv().is_ok() {}
        rig.nothing(process).await.unwrap();
        assert!(rig.job(job).is_none());
        let run = rig.newest(id, RoutineOutcome::Quiet).await;
        assert_eq!((run.job, run.why), (None, None));
        // Its CLI goes on for a moment, and nobody waits for it.
        for args in [
            json!({ "result": "Once more" }),
            json!({ "result": "Once more", "nothing_found": true }),
        ] {
            let _ = rig.call_if_there(process, args).await;
        }
        rig.is("its agent is still there", || {
            rig.orch.process_info(process).is_none()
        })
        .await;

        // The list without it came first, and it never had a result to see.
        let mut order = Vec::new();
        while let Ok(event) = rig.events.try_recv() {
            match event {
                PodiumEvent::JobsChanged { jobs } => {
                    let mine = jobs.iter().find(|j| j.id == job);
                    assert!(
                        mine.is_none_or(|j| j.state == JobState::Working),
                        "{mine:?}"
                    );
                    order.push(("job", mine.is_none()));
                }
                PodiumEvent::RoutinesChanged { routines } => {
                    let mine = routines.iter().find(|r| r.id == id).unwrap();
                    let quiet = mine.runs[0].outcome == RoutineOutcome::Quiet;
                    order.push(("routine", quiet));
                }
                PodiumEvent::AssistantEvent {
                    event: AssistantEvent::AgentFinished { .. },
                } => panic!("the user was told"),
                _ => {}
            }
        }
        let gone = order.iter().position(|e| *e == ("job", true)).unwrap();
        let quiet = order.iter().position(|e| *e == ("routine", true)).unwrap();
        assert!(gone < quiet, "{order:?}");

        // The next one hears it.
        let next = rig.orch.routine_run(id).await.unwrap();
        let process = rig.agent(next, None).await;
        let argv = rig.argv(process);
        let prompt = first_message(&argv);
        assert!(prompt.contains(" and found nothing to report."), "{prompt}");
        rig.nothing(process).await.unwrap();
        rig.orch.routine_remove(id).unwrap();
    }
    rig.stop().await;
}

impl Rig {
    /// [`Self::call`] of an agent that may be gone by now.
    async fn call_if_there(&self, process: ProcessId, args: Value) -> Result<String, String> {
        let config = after(&self.argv(process), "--mcp-config").to_string();
        match Path::new(&config).exists() {
            true => self.call(process, "job_done", args).await,
            false => Ok(String::new()),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_user_is_part_of_stays_also_when_nothing_was_found() {
    let rig = Rig::new().await;
    let id = rig.put(rig.fields("Shop"));

    // They wrote in the thread.
    let job = rig.orch.routine_run(id).await.unwrap();
    let process = rig.agent(job, None).await;
    rig.orch.job_send(job, "Also the old ones").await.unwrap();
    rig.nothing(process).await.unwrap();
    assert_eq!(rig.job(job).unwrap().state, JobState::Ready);
    let thread = rig.orch.job_get(job).unwrap().thread;
    let result = thread.last().unwrap();
    assert_eq!(
        (result.from, &*result.text),
        (ThreadFrom::Agent, "Nothing to report.")
    );
    rig.newest(id, RoutineOutcome::Done).await;

    // It asked them something.
    let job = rig.orch.routine_run(id).await.unwrap();
    let process = rig.agent(job, None).await;
    let asks = json!({ "question": "Which shop?" });
    let (_, ()) = tokio::join!(rig.call(process, "job_ask", asks), async {
        rig.is("no question", || rig.job(job).unwrap().question.is_some())
            .await;
        let question = rig.job(job).unwrap().question.unwrap();
        rig.orch.job_answer(job, question.id, "A").await.unwrap();
    });
    rig.nothing(process).await.unwrap();
    assert_eq!(rig.job(job).unwrap().state, JobState::Ready);

    // And an ordinary job is no routine.
    let project = Some(rig.orch.list_projects()[0].id);
    let ordinary = rig.orch.job_create("Look", project, JobOrigin::You, vec![]);
    let ordinary = ordinary.await.unwrap().id;
    // Nobody agreed to this one yet.
    rig.is("not asked", || {
        rig.job(ordinary).unwrap().question.is_some()
    })
    .await;
    let question = rig.job(ordinary).unwrap().question.unwrap();
    let start = rig.orch.job_answer(ordinary, question.id, "Start");
    start.await.unwrap();
    let process = rig.agent(ordinary, None).await;
    let refused = rig.nothing(process).await.unwrap_err();
    assert!(refused.contains("no run of a routine"), "{refused}");
    assert_eq!(rig.job(ordinary).unwrap().state, JobState::Working);
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_ends_without_a_result_says_why_and_makes_way() {
    let rig = Rig::new().await;
    for fields in [rig.fields("Shop"), rig.office("Office")] {
        let id = rig.put(fields);
        // Once is nothing: it goes on, held to the same tools.
        let job = rig.orch.routine_run(id).await.unwrap();
        let process = rig.agent(job, None).await;
        rig.crash(process);
        rig.is("not back", || {
            let process = rig.job(job).and_then(|job| job.agent?.process_id);
            process.is_some_and(|p| rig.argv_file(p).exists() && rig.runs(p))
        })
        .await;
        let process = rig.job(job).unwrap().agent.unwrap().process_id.unwrap();
        let argv = rig.argv(process);
        is_locked(&argv);
        assert_eq!(after(&argv, "--model"), "haiku");
        assert!(argv.contains(&"--resume".to_string()));
        assert_eq!(rig.outcomes(id), [RoutineOutcome::Running]);

        rig.crash(process);
        let run = rig.newest(id, RoutineOutcome::Failed).await;
        assert_eq!(run.why.unwrap(), "The agent crashed again.");
        assert_eq!(rig.job(job).unwrap().state, JobState::NeedsYou);

        // The next one takes its place: no button starts the old one again.
        rig.pass(5);
        let (next, process) = rig.started(id).await;
        let old = rig.job(job).unwrap();
        assert_eq!((old.state, old.question), (JobState::Done, None));
        assert_eq!(
            rig.outcomes(id),
            [RoutineOutcome::Running, RoutineOutcome::Failed]
        );

        // The user stops it, and later has it go on after all.
        rig.orch.user_stop_process(process).await.unwrap();
        let run = rig.newest(id, RoutineOutcome::Failed).await;
        assert_eq!(run.why.unwrap(), "Its agent was stopped.");
        rig.is("still running", || !rig.runs(process)).await;
        rig.orch.job_send(next, "Go on after all").await.unwrap();
        let (again, process) = rig.started(id).await;
        assert_eq!(again, next);
        rig.done(process, "Done.").await;
        rig.newest(id, RoutineOutcome::Done).await;
        rig.orch.routine_remove(id).unwrap();
    }
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_whose_agent_cannot_start_leaves_no_job() {
    let rig = Rig::new().await;
    let id = rig.put(rig.fields("Shop"));
    // The most agents a project can have.
    let project = rig.orch.list_projects()[0].id;
    for _ in 0..8 {
        rig.orch
            .spawn_agent(project, None, None, None, vec![], vec![], false, None, None)
            .await
            .unwrap();
    }
    for _ in 0..3 {
        let next = rig.routine(id).next_run;
        rig.pass(5);
        rig.is("not looked", || rig.routine(id).next_run > next)
            .await;
        let run = rig.newest(id, RoutineOutcome::Failed).await;
        assert_eq!(run.job, None);
        assert!(run
            .why
            .unwrap()
            .starts_with("No agent could be started in webshop: "));
        assert!(rig.orch.jobs_list().is_empty());
    }
    rig.is("more than one", || {
        rig.outcomes(id) == [RoutineOutcome::Failed]
    })
    .await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_goes_on_after_a_restart_and_no_second_one_starts() {
    let mut rig = Rig::new().await;
    let shop = rig.put(rig.fields("Shop"));
    let office = rig.put(rig.office("Office"));
    let mut jobs = Vec::new();
    for id in [shop, office] {
        let job = rig.orch.routine_run(id).await.unwrap();
        jobs.push((id, job, rig.agent(job, None).await));
    }
    rig.quit().await;
    // Longer than either schedule: both are due when Podium is back.
    rig.pass(60);
    let launches = rig.launches();
    rig.start().await;
    for (id, ..) in &jobs {
        let run = rig.newest(*id, RoutineOutcome::Skipped).await;
        assert_eq!(run.why.unwrap(), "The last run is still going.");
    }
    rig.open_project("webshop").await;
    for (id, job, before) in jobs {
        let process = rig.agent(job, Some(before)).await;
        let argv = rig.argv(process);
        is_locked(&argv);
        assert_eq!(after(&argv, "--model"), "haiku");
        assert!(argv.contains(&"--resume".to_string()), "{argv:?}");
        assert_eq!(
            rig.outcomes(id),
            [RoutineOutcome::Skipped, RoutineOutcome::Running]
        );
        rig.done(process, "Done.").await;
        rig.is("not done", || rig.outcomes(id)[1] == RoutineOutcome::Done)
            .await;
    }
    assert_eq!(rig.launches(), launches + 2);
    assert_eq!(rig.orch.jobs_list().len(), 2);
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_does_not_come_back_after_a_restart_failed() {
    let mut rig = Rig::new().await;
    let id = rig.put(rig.fields("Shop"));
    let job = rig.orch.routine_run(id).await.unwrap();
    rig.agent(job, None).await;
    // Agents are not brought back unasked, says the user.
    rig.orch.set_agent_remember_sessions(false).unwrap();
    rig.quit().await;
    rig.start().await;
    let run = rig.newest(id, RoutineOutcome::Failed).await;
    assert_eq!(run.job, Some(job));
    assert_eq!(
        run.why.unwrap(),
        "Podium was closed while this agent was working."
    );
    rig.open_project("webshop").await;
    rig.pass(5);
    let (next, _) = rig.started(id).await;
    assert_ne!(next, job);
    rig.quit().await;

    // Podium closed before there was an agent, and before the run was even
    // written down.
    let file = rig.path().join("jobs.json");
    let mut jobs: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let mine = jobs.as_array_mut().unwrap().iter_mut();
    let mine = mine
        .map(|job| job.as_object_mut().unwrap())
        .find(|job| job["id"] == next.to_string())
        .unwrap();
    mine.remove("agent");
    mine.insert("state".to_string(), json!("starting"));
    std::fs::write(&file, jobs.to_string()).unwrap();
    let file = rig.path().join("routines.json");
    let mut routines: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    routines[0]["runs"].as_array_mut().unwrap().remove(0);
    std::fs::write(&file, routines.to_string()).unwrap();
    let launches = rig.launches();
    rig.start().await;
    let run = rig.newest(id, RoutineOutcome::Failed).await;
    assert_eq!(run.job, None);
    assert_eq!(
        run.why.unwrap(),
        "Podium closed before an agent was started."
    );
    assert!(rig.job(next).is_none());
    assert_eq!(rig.launches(), launches);

    // One whose job is gone holds up nothing.
    let mut routines: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    routines[0]["runs"][0] =
        json!({ "at": rig.routine(id).runs[0].at, "outcome": "running", "job": next });
    rig.quit().await;
    std::fs::write(&file, routines.to_string()).unwrap();
    rig.start().await;
    let run = rig.newest(id, RoutineOutcome::Failed).await;
    assert_eq!(run.why.unwrap(), "Its job is gone.");
    rig.open_project("webshop").await;
    rig.pass(5);
    rig.started(id).await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_was_missed_while_podium_was_closed_is_one_run() {
    let mut rig = Rig::new().await;
    let id = rig.put(rig.fields("Shop"));
    rig.quit().await;
    rig.pass(60 * 24 * 3);
    // The project opens a while later than Podium, as from the frontend.
    rig.cli.0.store(false, Ordering::SeqCst);
    rig.start().await;
    rig.newest(id, RoutineOutcome::Skipped).await;
    rig.open_project("webshop").await;
    rig.pass(5);
    let (job, process) = rig.started(id).await;
    rig.nothing(process).await.unwrap();
    assert!(rig.job(job).is_none());
    // Not one more for all the others that it missed.
    let next = rig.routine(id).next_run.unwrap();
    assert_eq!(next, *rig.now.lock().unwrap() + TimeDelta::minutes(5));
    assert_eq!(rig.launches(), 1);
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn with_the_assistant_off_only_the_user_starts_a_run() {
    let mut rig = Rig::new().await;
    let id = rig.put(rig.fields("Shop"));
    let off = {
        let fields = rig.fields("Off");
        rig.orch.routine_put(None, fields, false).unwrap().id
    };
    let power = |rig: &Rig, on| rig.orch.set_assistant_enabled(on).unwrap();
    // One whose turn came just before does not start any more.
    std::fs::write(rig.path().join("hold"), "").unwrap();
    rig.pass(5);
    rig.is("nobody asks", || rig.asked() == 1).await;
    let mut events = rig.orch.subscribe_events();
    power(&rig, false);
    let told = std::iter::from_fn(|| events.try_recv().ok());
    let told = told.filter(|e| matches!(e, PodiumEvent::RoutinesChanged { .. }));
    assert_eq!(told.count(), 1);
    std::fs::remove_file(rig.path().join("hold")).unwrap();
    let shown = |id| {
        let routine = rig.routine(id);
        (routine.on, routine.paused, routine.next_run)
    };
    assert_eq!(shown(id), (true, true, None));
    assert_eq!(shown(off), (false, false, None));

    // Looks of the clock go by, days of them.
    for _ in 0..5 {
        rig.pass(60 * 24);
        sleep(Duration::from_millis(60)).await;
    }
    assert_eq!((rig.launches(), rig.outcomes(id)), (0, vec![]));
    // By hand it goes, and finishes also when it is switched off meanwhile.
    power(&rig, true);
    let job = rig.orch.routine_run(id).await.unwrap();
    let process = rig.agent(job, None).await;
    power(&rig, false);
    rig.done(process, "Done.").await;
    rig.newest(id, RoutineOutcome::Done).await;
    let job = rig.orch.routine_run(id).await.unwrap();
    let process = rig.agent(job, None).await;
    rig.done(process, "Done.").await;
    rig.newest(id, RoutineOutcome::Done).await;
    let runs = rig.outcomes(id).len();

    // Nor after a restart; and on again nothing that was missed comes by.
    for restart in [false, true] {
        rig.pass(60 * 24 * 3);
        if restart {
            rig.quit().await;
            rig.pass(60 * 24 * 3);
            rig.start().await;
            rig.open_project("webshop").await;
        }
        sleep(Duration::from_millis(80)).await;
        power(&rig, true);
        let now = *rig.now.lock().unwrap();
        let next = rig.routine(id).next_run;
        assert_eq!(next, Some(now + TimeDelta::minutes(5)), "{restart}");
        sleep(Duration::from_millis(80)).await;
        assert_eq!(rig.outcomes(id).len(), runs);
        // Already on: nothing starts anew.
        rig.pass(1);
        power(&rig, true);
        assert_eq!(rig.routine(id).next_run, next);
        power(&rig, false);
    }
    assert_eq!(rig.outcomes(off), []);
    power(&rig, true);
    rig.pass(5);
    rig.started(id).await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_counts_for_the_next_run_and_holds_back_one_that_is_starting() {
    let rig = Rig::new().await;
    let id = rig.put(rig.fields("Shop"));
    let change = |change: &dyn Fn(&mut RoutineFields), on| {
        let mut fields = rig.routine(id).fields;
        change(&mut fields);
        rig.orch.routine_put(Some(id), fields, on).unwrap()
    };
    // Taken away while the tools are looked up: the run does not have it.
    std::fs::write(rig.path().join("hold"), "").unwrap();
    let orch = Arc::clone(&rig.orch);
    let run = tokio::spawn(async move { orch.routine_run(id).await });
    rig.is("nobody asks", || rig.asked() == 1).await;
    change(&|f| f.tools.mcp = vec![SEND.to_string()], true);
    std::fs::remove_file(rig.path().join("hold")).unwrap();
    let job = run.await.unwrap().unwrap();
    let process = rig.agent(job, None).await;
    let has = |process, tool: &str| {
        let argv = rig.argv(process);
        let settings: Value = serde_json::from_str(after(&argv, "--settings")).unwrap();
        let allow = settings["permissions"]["allow"].as_array().unwrap().clone();
        allow.iter().any(|rule| rule == tool)
    };
    assert!(has(process, SEND) && !has(process, LOOK));

    // One that goes on keeps what it has, also when it comes back.
    change(&|f| f.tools.mcp = vec![LOOK.to_string()], false);
    rig.crash(process);
    rig.is("not back", || {
        rig.argv_file(process).exists() && rig.runs(process)
    })
    .await;
    assert!(has(process, SEND) && !has(process, LOOK));
    assert_eq!(rig.outcomes(id), [RoutineOutcome::Running]);
    rig.done(process, "Done.").await;
    rig.newest(id, RoutineOutcome::Done).await;

    // Off: only by hand. A second routine shows that the clock went by.
    let other = rig.put(rig.fields("Other"));
    assert_eq!(rig.routine(id).next_run, None);
    rig.pass(30);
    let (_, busy) = rig.started(other).await;
    rig.done(busy, "Done.").await;
    assert_eq!(rig.outcomes(id), [RoutineOutcome::Done]);
    let job = rig.orch.routine_run(id).await.unwrap();
    let process = rig.agent(job, None).await;
    assert!(has(process, LOOK) && !has(process, SEND));

    // Removed: the run finishes, and says so to nobody.
    rig.orch.routine_remove(id).unwrap();
    rig.done(process, "Done.").await;
    assert_eq!(rig.job(job).unwrap().state, JobState::Ready);
    assert!(rig.orch.routine_run(id).await.is_err());

    // Removed or switched off while the tools are looked up: no run.
    std::fs::write(rig.path().join("hold"), "").unwrap();
    let asked = rig.asked();
    rig.pass(5);
    rig.is("nobody asks", || rig.asked() > asked).await;
    let fields = rig.routine(other).fields;
    let off = rig.orch.routine_put(Some(other), fields, false).unwrap();
    let launches = rig.launches();
    std::fs::remove_file(rig.path().join("hold")).unwrap();
    // The next one can only start once that one gave up.
    let job = loop {
        match rig.orch.routine_run(other).await {
            Ok(job) => break job,
            Err(e) => assert!(e.to_string().contains("is starting"), "{e}"),
        }
        sleep(Duration::from_millis(5)).await;
    };
    rig.agent(job, None).await;
    assert_eq!(rig.launches(), launches + 1);
    assert_eq!(rig.outcomes(other).len(), off.runs.len() + 1);
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn routines_that_are_due_together_start_one_after_the_other() {
    let rig = Rig::with(watch(), Duration::from_secs(3600)).await;
    let first = rig.put(rig.office("First"));
    rig.pass(1);
    let second = rig.put(rig.office("Second"));
    rig.pass(10);
    let (_, process) = rig.started(first).await;
    // The clock looked again since: it says that the first is still busy.
    rig.pass(5);
    rig.newest(first, RoutineOutcome::Skipped).await;
    assert_eq!(rig.routine(second).runs, []);
    // By hand it does not wait for that, but it does for a place.
    let job = rig.orch.routine_run(second).await.unwrap();
    rig.is("not in line", || {
        rig.job(job)
            .is_some_and(|job| job.status_line.starts_with("Waiting in line"))
    })
    .await;
    assert!(rig.outcomes(second).contains(&RoutineOutcome::Running));
    rig.done(process, "Done.").await;
    rig.agent(job, None).await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_agents_of_finished_runs_do_not_pile_up() {
    let keep = JobWatchConfig {
        keep_done: Duration::from_millis(50),
        ..watch()
    };
    let rig = Rig::with(keep, Duration::ZERO).await;
    let id = rig.put(rig.fields("Shop"));
    for _ in 0..3 {
        let job = rig.orch.routine_run(id).await.unwrap();
        let process = rig.agent(job, None).await;
        rig.done(process, "One question.").await;
        rig.is("its agent stays", || {
            rig.orch.process_info(process).is_none()
        })
        .await;
        // What it found waits for the user all the same.
        assert_eq!(rig.job(job).unwrap().state, JobState::Ready);
    }
    rig.stop().await;
}

/// It can still be at work after its result.
#[tokio::test(flavor = "multi_thread")]
async fn the_next_run_does_not_start_beside_the_agent_of_a_finished_one() {
    let rig = Rig::new().await;
    let id = rig.put(rig.fields("Shop"));
    let first = rig.orch.routine_run(id).await.unwrap();
    let old = rig.agent(first, None).await;
    rig.done(old, "One question.").await;
    assert!(rig.runs(old));
    let second = rig.orch.routine_run(id).await.unwrap();
    assert!(rig.orch.process_info(old).is_none());
    // What it found waits for the user all the same.
    assert_eq!(rig.job(first).unwrap().state, JobState::Ready);
    let process = rig.agent(second, None).await;
    rig.done(process, "Another one.").await;

    // What the user writes there brings it back, held to the same tools.
    rig.orch.job_send(first, "Which one?").await.unwrap();
    let back = rig.agent(first, Some(old)).await;
    let settings = |process| -> Value {
        serde_json::from_str(after(&rig.argv(process), "--settings")).unwrap()
    };
    assert!(rig.argv(back).contains(&"--resume".to_string()));
    let (now, new) = (settings(back), settings(process));
    assert_eq!(now["permissions"]["allow"], new["permissions"]["allow"]);
    // And that is work the next run waits for.
    let refused = rig.orch.routine_run(id).await.unwrap_err().to_string();
    assert!(refused.contains("still going"), "{refused}");
    assert!(rig.runs(back));
    rig.done(back, "That one.").await;

    // So is what they type in its terminal, which its job does not show.
    rig.orch.write_stdin(back, b"and now?\r").await.unwrap();
    let refused = rig.orch.routine_run(id).await.unwrap_err().to_string();
    assert!(
        refused.contains("in the terminal of the last run"),
        "{refused}"
    );
    assert!(rig.runs(back));
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_cannot_be_read_is_kept_and_runs_nothing() {
    let mut rig = Rig::new().await;
    rig.put(rig.fields("Shop"));
    rig.quit().await;
    let file = rig.path().join("routines.json");
    std::fs::write(&file, "[{").unwrap();
    rig.start().await;
    assert_eq!(rig.orch.routines_list(), []);
    let notices = rig.orch.take_notices().join("\n");
    assert!(notices.contains("routines.json.bad"), "{notices}");
    let bad = std::fs::read_to_string(rig.path().join("routines.json.bad"));
    assert_eq!(bad.unwrap(), "[{");
    // Closed: a new one needs its project open, a stored one keeps it.
    let fields = rig.fields("Shop");
    assert!(rig.orch.routine_put(None, fields.clone(), true).is_err());
    rig.open_project("webshop").await;
    let id = rig.put(fields);
    let project = rig.orch.list_projects()[0].id;
    let RoutinePlace::Project { id: open, .. } = rig.routine(id).fields.place else {
        panic!("no project");
    };
    assert_eq!(open, Some(project));
    rig.orch.close_project(project).await.unwrap();
    let mut fields = rig.routine(id).fields;
    fields.name = "Shop 2".to_string();
    let kept = rig.orch.routine_put(Some(id), fields.clone(), true);
    assert_eq!(kept.unwrap().fields.name, "Shop 2");
    fields.place = RoutinePlace::Project {
        id: None,
        root: "/".to_string(),
        name: "Everything".to_string(),
    };
    assert!(rig.orch.routine_put(Some(id), fields, true).is_err());
    rig.stop().await;
}
