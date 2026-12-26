//! The job tools over a real MCP server: each agent reaches its own job, by
//! the caller key only its MCP config holds.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use podium_core::mcp::{self, McpServer, CALLER_HEADER, LOOKUP_PATH};
use podium_core::{
    AdapterRegistry, AgentAdapter, AgentLaunchCtx, AssistantEvent, CoreResult, Job, JobAgent,
    JobId, JobOrigin, JobState, LaunchPlan, OnJob, Orchestrator, PodiumEvent, ProcessId, ProjectId,
    QuestionTo, SubagentConfig, SubagentKind, ThreadFrom,
};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};

const TEST_TIMEOUT: Duration = Duration::from_secs(30);
const JOB_TOOLS: [&str; 5] = [
    "job_update",
    "job_ask",
    "job_done",
    "job_list",
    "job_handover",
];

/// Sleeps, and keeps each launch's caller key: what a real adapter writes into
/// that session's MCP config.
#[derive(Default)]
struct KeyAdapter {
    keys: Mutex<HashMap<ProcessId, String>>,
}

impl AgentAdapter for KeyAdapter {
    fn id(&self) -> &'static str {
        "keyfake"
    }

    fn display_name(&self) -> &'static str {
        "Key fake"
    }

    fn binary(&self) -> &'static str {
        "keyfake"
    }

    fn build_launch(&self, ctx: &AgentLaunchCtx) -> CoreResult<LaunchPlan> {
        if let Some(key) = ctx.caller_key {
            self.keys
                .lock()
                .unwrap()
                .insert(ctx.process_id, key.to_string());
        }
        Ok(LaunchPlan {
            command: "sleep 30".to_string(),
            env: Vec::new(),
            restart: None,
        })
    }

    fn is_available(&self, _wsl: Option<&podium_core::platform::WslBackend>) -> bool {
        true
    }
}

struct Rig {
    orch: Arc<Orchestrator>,
    server: McpServer,
    adapter: Arc<KeyAdapter>,
    project: ProjectId,
    dir: tempfile::TempDir,
}

/// An agent, the key it calls with, and its job.
struct Agent {
    process: ProcessId,
    key: String,
    job: JobId,
}

impl Rig {
    async fn new(answer_wait: Duration) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let adapter = Arc::new(KeyAdapter::default());
        let orch = Arc::new(
            Orchestrator::new()
                .with_adapters(AdapterRegistry::new(vec![adapter.clone()]))
                .with_subagent_config(SubagentConfig {
                    adapter_id: "keyfake".to_string(),
                    ..SubagentConfig::default()
                }),
        );
        orch.set_assistant_workspace(dir.path().join("assistant-workspace"))
            .unwrap();
        let server =
            mcp::start_with_answer_wait(Arc::clone(&orch), dir.path().join("mcp"), answer_wait)
                .await
                .unwrap();
        let root = dir.path().join("webshop");
        std::fs::create_dir_all(&root).unwrap();
        let project = orch.open_project(root).await.unwrap();
        Self {
            orch,
            server,
            adapter,
            project,
            dir,
        }
    }

    /// A project agent, on no job yet.
    async fn spawn(&self) -> (ProcessId, String) {
        let process = self
            .orch
            .spawn_agent(
                self.project,
                Some("keyfake".to_string()),
                None,
                None,
                Vec::new(),
                Vec::new(),
                false,
                None,
                None,
            )
            .await
            .unwrap();
        (process, self.key(process))
    }

    fn key(&self, process: ProcessId) -> String {
        self.adapter.keys.lock().unwrap()[&process].clone()
    }

    async fn agent_on(&self, origin: JobOrigin) -> Agent {
        self.agent_at("Fix the login redirect", None, origin).await
    }

    async fn agent_at(&self, title: &str, project: Option<ProjectId>, origin: JobOrigin) -> Agent {
        let (process, key) = self.spawn().await;
        let job = self
            .orch
            .job_create(title, project, origin, Vec::new())
            .await
            .unwrap()
            .id;
        self.orch
            .job_set_agent(
                job,
                JobAgent {
                    process_id: Some(process),
                    session_id: None,
                    name: "checkout-fix".to_string(),
                    color: None,
                },
            )
            .unwrap();
        Agent { process, key, job }
    }

    async fn agent(&self) -> Agent {
        self.agent_on(JobOrigin::You).await
    }

    fn job(&self, id: JobId) -> Job {
        self.orch.job_get(id).unwrap()
    }

    /// Open a session on the agents' route.
    async fn session(&self) -> Session {
        Session::open(&self.server, "/mcp", self.server.token()).await
    }
}

struct Session {
    url: String,
    path: &'static str,
    token: String,
    id: String,
}

impl Session {
    async fn open(server: &McpServer, path: &'static str, token: &str) -> Self {
        let mut session = Self {
            url: server.url().to_string(),
            path,
            token: token.to_string(),
            id: String::new(),
        };
        let init = json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": { "name": "podium-test", "version": "0.0.0" },
            },
        });
        let response = session.post(None, &init).await;
        session.id = response
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("mcp-session-id")
                    .then(|| value.trim().to_string())
            })
            .expect("Mcp-Session-Id header");
        let initialized = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        session.post(None, &initialized).await;
        session
    }

    /// One HTTP/1.0 POST, so the body is close-delimited rather than chunked.
    async fn post(&self, key: Option<&str>, body: &Value) -> String {
        let addr = self.url.strip_prefix("http://").unwrap();
        let body = body.to_string();
        let mut headers = format!("Authorization: Bearer {}\r\n", self.token);
        if !self.id.is_empty() {
            headers.push_str(&format!("Mcp-Session-Id: {}\r\n", self.id));
        }
        if let Some(key) = key {
            headers.push_str(&format!("{CALLER_HEADER}: {key}\r\n"));
        }
        let request = format!(
            "POST {} HTTP/1.0\r\nHost: {addr}\r\nAccept: application/json, text/event-stream\r\nContent-Type: application/json\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.path,
            body.len()
        );
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        timeout(TEST_TIMEOUT, stream.read_to_end(&mut response))
            .await
            .expect("timely response")
            .unwrap();
        String::from_utf8_lossy(&response).into_owned()
    }

    /// The JSON-RPC answer to `method`.
    async fn rpc(&self, key: Option<&str>, method: &str, params: Value) -> Value {
        let body = json!({ "jsonrpc": "2.0", "id": 2, "method": method, "params": params });
        let response = self.post(key, &body).await;
        let payload = &response[response.find("\r\n\r\n").expect("a body")..];
        // A plain JSON body, or one `data:` line per SSE event.
        payload
            .lines()
            .filter_map(|line| {
                serde_json::from_str::<Value>(line.strip_prefix("data:").unwrap_or(line).trim())
                    .ok()
            })
            .find(|value| value["id"] == 2)
            .unwrap_or_else(|| panic!("no answer in {response}"))
    }

    /// A tool's text, or its error message. The key is in neither.
    async fn call(&self, key: Option<&str>, tool: &str, args: Value) -> Result<String, String> {
        let answer = self
            .rpc(
                key,
                "tools/call",
                json!({ "name": tool, "arguments": args }),
            )
            .await;
        if let Some(key) = key {
            assert!(!answer.to_string().contains(key), "the key leaked");
        }
        match answer["error"]["message"].as_str() {
            Some(error) => Err(error.to_string()),
            None => Ok(answer["result"]["content"][0]["text"]
                .as_str()
                .expect("text content")
                .to_string()),
        }
    }

    async fn tools(&self, key: Option<&str>) -> Vec<String> {
        self.rpc(key, "tools/list", json!({})).await["result"]["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .filter_map(|tool| tool["name"].as_str().map(str::to_string))
            .collect()
    }
}

#[cfg_attr(windows, ignore = "the fake agent runs `sleep`")]
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_updates_asks_and_hands_in_its_result() {
    let rig = Rig::new(TEST_TIMEOUT).await;
    let agent = rig.agent().await;
    let session = rig.session().await;
    let key = Some(agent.key.as_str());

    session
        .call(key, "job_update", json!({ "status": "Reading the router" }))
        .await
        .unwrap();
    assert_eq!(rig.job(agent.job).summary.status_line, "Reading the router");

    let asking = {
        let session = Session::open(&rig.server, "/mcp", rig.server.token()).await;
        let key = agent.key.clone();
        tokio::spawn(async move {
            let args = json!({
                "question": "Redirect to the cart or the home page?",
                "options": ["Cart", "Home"],
                "recommended": 0,
            });
            session.call(Some(&key), "job_ask", args).await
        })
    };
    let question = timeout(TEST_TIMEOUT, async {
        loop {
            let question = rig.job(agent.job).summary.question;
            if let Some(question) = question.filter(|q| rig.orch.is_waited_for(q.id)) {
                return question;
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("a call that waits");
    assert_eq!(question.options, ["Cart", "Home"]);
    assert_eq!(question.recommended, Some(0));
    assert_eq!(question.to, QuestionTo::You);
    assert_eq!(rig.job(agent.job).summary.state, JobState::NeedsYou);
    rig.orch
        .job_answer(agent.job, question.id, "Cart")
        .await
        .unwrap();
    assert_eq!(asking.await.unwrap().unwrap(), "Cart");

    for result in [
        "Redirects to the cart; tests pass.",
        "Also the guest checkout.",
    ] {
        session
            .call(key, "job_done", json!({ "result": result }))
            .await
            .unwrap();
        let job = rig.job(agent.job);
        assert_eq!(job.summary.state, JobState::Ready);
        let last = job.thread.last().unwrap();
        assert_eq!((last.from, last.text.as_str()), (ThreadFrom::Agent, result));
    }

    for (tool, args) in [
        ("job_update", json!({ "status": " " })),
        ("job_ask", json!({ "question": "" })),
        ("job_done", json!({ "result": "" })),
    ] {
        session.call(key, tool, args).await.unwrap_err();
    }
    rig.orch.shutdown().await;
}

#[cfg_attr(windows, ignore = "the fake agent runs `sleep`")]
#[tokio::test(flavor = "multi_thread")]
async fn a_question_nobody_answers_in_time_stays_open() {
    let rig = Rig::new(Duration::from_millis(20)).await;
    let agent = rig.agent().await;
    let session = rig.session().await;
    let key = Some(agent.key.as_str());

    let reply = session
        .call(key, "job_ask", json!({ "question": "Merge now?" }))
        .await
        .unwrap();
    assert!(reply.contains("arrives as a message"), "{reply}");
    let question = rig.job(agent.job).summary.question.expect("still open");
    rig.orch
        .job_answer(agent.job, question.id, "Yes")
        .await
        .unwrap();

    let many = json!({ "question": "Which?", "options": ["a", "b", "c", "d", "e", "f", "g"] });
    let error = session.call(key, "job_ask", many).await.unwrap_err();
    assert!(error.contains("at most 6"), "{error}");
    let theirs = json!({ "question": "Which page?", "to": "colleague" });
    let error = session
        .call(key, "job_ask", theirs.clone())
        .await
        .unwrap_err();
    assert!(error.contains("did not come from a colleague"), "{error}");
    assert_eq!(rig.job(agent.job).summary.question, None);

    let colleague = rig
        .agent_on(JobOrigin::Colleague {
            name: "Alice".to_string(),
            source: "Slack".to_string(),
            conversation: "C-fictitious".to_string(),
            thread: "1".to_string(),
            trusted: true,
        })
        .await;
    session
        .call(Some(&colleague.key), "job_ask", theirs)
        .await
        .unwrap();
    let job = rig.job(colleague.job);
    assert_eq!(job.summary.state, JobState::Working);
    assert_eq!(job.summary.question.unwrap().to, QuestionTo::Colleague);
    rig.orch.shutdown().await;
}

#[cfg_attr(windows, ignore = "the fake agent runs `sleep`")]
#[tokio::test(flavor = "multi_thread")]
async fn no_agent_reaches_another_agents_job() {
    let rig = Rig::new(Duration::from_millis(20)).await;
    let a = rig.agent().await;
    let b = rig.agent().await;
    assert_ne!(a.key, b.key);
    assert_eq!(a.key.len(), 64);
    let session = rig.session().await;
    let before = rig.job(b.job);

    for (tool, args) in [
        ("job_update", json!({ "status": "Mine" })),
        ("job_ask", json!({ "question": "Mine?" })),
        ("job_done", json!({ "result": "Mine" })),
    ] {
        // Ids in the arguments are not read: the key alone picks the job.
        let mut spoofed = args.clone();
        spoofed["process_id"] = json!(b.process.to_string());
        spoofed["job_id"] = json!(b.job.to_string());
        session.call(Some(&a.key), tool, spoofed).await.unwrap();

        // An agent on no job may only say that it has finished.
        let (_, jobless) = rig.spawn().await;
        let jobless = (tool != "job_done").then_some(jobless.as_str());
        for key in [None, Some("not-a-key"), jobless] {
            let error = session.call(key, tool, args.clone()).await.unwrap_err();
            assert!(error.contains("not on a job"), "{error}");
            assert!(!error.contains(&a.key) && !error.contains(&b.key));
        }
    }
    assert_eq!(rig.job(b.job), before);
    rig.orch.shutdown().await;
}

/// The agents the user is told have finished, with what, since the last call.
fn finished(
    events: &mut tokio::sync::broadcast::Receiver<PodiumEvent>,
) -> Vec<(ProcessId, String)> {
    let mut told = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let PodiumEvent::AssistantEvent {
            event: AssistantEvent::AgentFinished { process_id, text },
        } = event
        {
            told.push((process_id, text));
        }
    }
    told
}

#[cfg_attr(windows, ignore = "the fake agent runs `sleep`")]
#[tokio::test(flavor = "multi_thread")]
async fn only_the_agent_on_a_todo_has_finished_when_it_ticks_that_off() {
    let rig = Rig::new(TEST_TIMEOUT).await;
    let session = rig.session().await;
    let (agent, key) = rig.spawn().await;
    let (_, other) = rig.spawn().await;
    let todo = rig.orch.add_todo(rig.project, "Wire up login", None);
    let todo = todo.unwrap().id;
    let loose = rig.orch.add_todo(rig.project, "Unowned", None).unwrap().id;
    rig.orch.assign_todo(rig.project, todo, agent).unwrap();
    let mut events = rig.orch.subscribe_events();

    // Another agent, and a CLI that Podium did not start.
    for (caller, id) in [
        (Some(other.as_str()), todo),
        (None, todo),
        (Some(key.as_str()), loose),
    ] {
        let args = json!({ "project_id": rig.project, "todo_id": id });
        session.call(caller, "complete_todo", args).await.unwrap();
        assert_eq!(finished(&mut events), []);
    }
    let args = json!({ "project_id": rig.project, "todo_id": todo });
    session
        .call(Some(&key), "complete_todo", args)
        .await
        .unwrap();
    let told = (agent, "Completed to-do: Wire up login".to_string());
    assert_eq!(finished(&mut events), [told]);
    rig.orch.shutdown().await;
}

#[cfg_attr(windows, ignore = "the fake agent runs `sleep`")]
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_without_a_job_that_finished_is_announced_unless_the_user_looks_at_it() {
    let rig = Rig::new(TEST_TIMEOUT).await;
    let session = rig.session().await;
    let (agent, key) = rig.spawn().await;
    let on_job = rig.agent().await;
    let mut events = rig.orch.subscribe_events();
    let mut told = || finished(&mut events);
    let done = async |key: &str, result: &str| {
        let result = json!({ "result": result });
        session.call(Some(key), "job_done", result).await
    };

    assert_eq!(
        done(&key, "Looked at it.").await.unwrap(),
        "The user is told."
    );
    assert_eq!(told(), [(agent, "Looked at it.".to_string())]);
    done(&key, " ").await.unwrap_err();
    rig.orch.set_viewing(Some(agent));
    done(&key, "Looked again.").await.unwrap();
    // On a job the job says it.
    done(&on_job.key, "Fixed.").await.unwrap();
    assert_eq!(told(), []);
    let job = rig.job(on_job.job);
    assert_eq!(job.summary.state, JobState::Ready);
    assert_eq!(job.thread.last().unwrap().text, "Fixed.");
    rig.orch.shutdown().await;
}

#[cfg_attr(windows, ignore = "the fake agent runs `sleep`")]
#[tokio::test(flavor = "multi_thread")]
async fn a_helpers_key_names_that_helper_only() {
    let rig = Rig::new(TEST_TIMEOUT).await;
    let request = "Count the fixtures";
    let job = rig
        .orch
        .job_create(request, None, JobOrigin::You, Vec::new())
        .await
        .unwrap()
        .id;
    let on = OnJob {
        job,
        session: None,
        color: None,
    };
    let helper = rig
        .orch
        .start_subagent(SubagentKind::Full, request, None, on)
        .await
        .unwrap()
        .process_id;
    assert_eq!(rig.orch.subagent_for_caller(&rig.key(helper)), Some(helper));
    let (agent, agent_key) = rig.spawn().await;
    assert_eq!(rig.orch.subagent_for_caller(&agent_key), None, "{agent}");
    rig.orch.shutdown().await;
}

fn alice() -> JobOrigin {
    JobOrigin::Colleague {
        name: "Alice".to_string(),
        source: "Slack".to_string(),
        conversation: "C-fictitious".to_string(),
        thread: "1".to_string(),
        trusted: true,
    }
}

#[cfg_attr(windows, ignore = "the fake agent runs `sleep`")]
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_sees_the_other_jobs_in_its_project_and_leaves_a_note() {
    let rig = Rig::new(TEST_TIMEOUT).await;
    let here = Some(rig.project);
    let a = rig.agent_at("Fix the cart", here, JobOrigin::You).await;
    let b = rig.agent_at("Round the prices", here, JobOrigin::You).await;
    let theirs = rig.agent_at("Alice's own words", here, alice()).await;
    let elsewhere = rig.agent().await;
    let session = rig.session().await;
    let key = Some(a.key.as_str());
    session
        .call(
            Some(&b.key),
            "job_update",
            json!({ "status": "Reading the prices" }),
        )
        .await
        .unwrap();

    let text = session.call(key, "job_list", json!({})).await.unwrap();
    assert!(!text.contains("own words"), "{text}");
    let listed: Vec<Value> = serde_json::from_str(&text).unwrap();
    let ids: Vec<&str> = listed.iter().filter_map(|j| j["id"].as_str()).collect();
    assert_eq!(ids, [b.job.to_string(), theirs.job.to_string()]);
    assert_eq!(
        listed[0],
        json!({
            "id": b.job.to_string(),
            "title": "Round the prices",
            "state": "working",
            "status": "Reading the prices",
            "changedFiles": null,
        })
    );
    assert_eq!(listed[1]["title"], "A colleague's request");

    let note = |to: JobId, note: &str| json!({ "to": to.to_string(), "note": note });
    session
        .call(
            key,
            "job_handover",
            note(b.job, "The cart rounds\nitself now."),
        )
        .await
        .unwrap();
    let last = rig.job(b.job).thread.pop().unwrap();
    assert_eq!(last.from, ThreadFrom::Podium);
    assert_eq!(
        last.text,
        "A note from the agent on \"Fix the cart\":\n\n> The cart rounds\n> itself now."
    );
    assert_eq!(rig.job(b.job).summary.state, JobState::Working);

    // Not to a colleague's, at work or not.
    let secret = note(theirs.job, "The user plans a launch");
    let error = session.call(key, "job_handover", secret).await.unwrap_err();
    assert!(error.contains("Put it in your result"), "{error}");
    assert!(!format!("{:?}", rig.job(theirs.job)).contains("launch"));

    // Nor to itself, another project, nothing, or one that has finished.
    let done = rig.agent_at("Sort the prices", here, JobOrigin::You).await;
    session
        .call(Some(&done.key), "job_done", json!({ "result": "Done" }))
        .await
        .unwrap();
    let long = "x".repeat(2001);
    for refused in [
        note(a.job, "Me"),
        note(elsewhere.job, "You"),
        note(JobId::new(), "Nobody"),
        json!({ "to": "not-an-id", "note": "Nobody" }),
        note(b.job, " "),
        note(b.job, &long),
        note(done.job, "Too late"),
    ] {
        session
            .call(key, "job_handover", refused)
            .await
            .unwrap_err();
    }
    // Refused ones do not count: four are left.
    for _ in 0..4 {
        session
            .call(key, "job_handover", note(b.job, "Again"))
            .await
            .unwrap();
    }
    let error = session
        .call(key, "job_handover", note(b.job, "And again"))
        .await
        .unwrap_err();
    assert!(error.contains("5 notes"), "{error}");
    session
        .call(Some(&b.key), "job_handover", note(a.job, "Thanks"))
        .await
        .unwrap();
    rig.orch.shutdown().await;
}

#[cfg_attr(windows, ignore = "the fake agent runs `sleep`")]
#[tokio::test(flavor = "multi_thread")]
async fn only_an_agent_on_the_users_own_project_job_reaches_other_jobs() {
    let rig = Rig::new(TEST_TIMEOUT).await;
    let here = Some(rig.project);
    let own = rig.agent_at("Fix the cart", here, JobOrigin::You).await;
    let theirs = rig.agent_at("Round the prices", here, alice()).await;
    let no_project = rig.agent().await;
    let (_, jobless) = rig.spawn().await;
    let before = rig.job(own.job);
    let session = rig.session().await;
    let has = |tools: &[String]| tools.iter().any(|t| t == "job_list" || t == "job_handover");

    assert!(has(&session.tools(Some(&own.key)).await));
    // It may only just have started: its job knows it a moment later.
    assert!(has(&session.tools(Some(&jobless)).await));
    for agent in [&theirs, &no_project] {
        let tools = session.tools(Some(&agent.key)).await;
        assert!(!has(&tools), "{tools:?}");
        assert!(tools.iter().any(|t| t == "job_done"), "{tools:?}");
    }
    for path in ["/mcp", LOOKUP_PATH] {
        let session = Session::open(&rig.server, path, rig.server.token()).await;
        for key in [&theirs.key, &no_project.key, &jobless] {
            let note = json!({ "to": own.job.to_string(), "note": "Hello" });
            session
                .call(Some(key), "job_list", json!({}))
                .await
                .unwrap_err();
            session
                .call(Some(key), "job_handover", note)
                .await
                .unwrap_err();
        }
    }
    assert_eq!(rig.job(own.job), before);
    rig.orch.shutdown().await;
}

#[cfg_attr(windows, ignore = "the fake agent runs `sleep`")]
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_that_makes_a_worktree_works_there() {
    let rig = Rig::new(TEST_TIMEOUT).await;
    let root = rig.dir.path().join("webshop");
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.name", "Test"],
        &["config", "user.email", "test@example.com"],
        &["commit", "--allow-empty", "-m", "initial"],
    ] {
        let done = std::process::Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(args)
            .output()
            .unwrap();
        assert!(done.status.success(), "{done:?}");
    }
    let here = Some(rig.project);
    let a = rig.agent_at("Fix the cart", here, JobOrigin::You).await;
    let b = rig.agent_at("Round the prices", here, JobOrigin::You).await;
    let session = rig.session().await;
    let files = || async {
        let list = session.call(Some(&a.key), "job_list", json!({})).await;
        serde_json::from_str::<Value>(&list.unwrap()).unwrap()[0]["changedFiles"].clone()
    };
    assert_eq!(files().await, Value::Null, "both in the project root");

    let args = json!({ "project_id": rig.project.to_string(), "name": "prices" });
    session
        .call(Some(&b.key), "create_worktree", args)
        .await
        .unwrap();
    assert_eq!(files().await, json!([]));
    std::fs::write(root.join(".podium/worktrees/prices/prices.txt"), "1\n").unwrap();
    assert_eq!(files().await, json!(["prices.txt"]));
    rig.orch.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_key_of_an_agent_there_are_no_job_tools() {
    let rig = Rig::new(TEST_TIMEOUT).await;
    for path in ["/mcp", LOOKUP_PATH] {
        let session = Session::open(&rig.server, path, rig.server.token()).await;
        let tools = session.tools(None).await;
        for tool in JOB_TOOLS {
            assert!(!tools.iter().any(|t| t == tool), "{tool} on {path}");
            let args =
                json!({ "status": "s", "question": "q", "result": "r", "to": "user", "note": "n" });
            session.call(None, tool, args).await.unwrap_err();
        }
    }
}
