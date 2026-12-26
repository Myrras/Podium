//! From a new job to its agent, with a fake `claude` as the router and a fake
//! agent that only sleeps. The fake router logs what it was given, so a test
//! can tell that it was never asked.

#[path = "common/exe.rs"]
mod exe;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use podium_core::agent::{AdapterRegistry, AgentAdapter, AgentLaunchCtx, LaunchPlan};
use podium_core::platform::WslBackend;
use podium_core::{
    AssistantConfig, Attachment, AutonomyMode, CoreResult, Job, JobId, JobOrigin, JobProject,
    JobState, McpConnectInfo, Orchestrator, ProjectId, SubagentConfig, SubagentKind, ThreadFrom,
};

/// Records what each agent was started with.
#[derive(Default)]
struct FakeAgent {
    /// Prompt and, for a sub-agent, its kind.
    launches: Mutex<Vec<(String, Option<SubagentKind>)>>,
    /// Whether each was told to make a worktree, and to ask about one.
    worktrees: Mutex<Vec<(bool, bool)>>,
}

impl AgentAdapter for FakeAgent {
    fn id(&self) -> &'static str {
        "claude-code"
    }

    fn display_name(&self) -> &'static str {
        "Fake"
    }

    fn binary(&self) -> &'static str {
        "fake"
    }

    fn build_launch(&self, ctx: &AgentLaunchCtx) -> CoreResult<LaunchPlan> {
        let prompt = ctx.prompt.unwrap_or_default().to_string();
        self.launches.lock().unwrap().push((prompt, ctx.subagent));
        self.worktrees
            .lock()
            .unwrap()
            .push((ctx.worktree, ctx.suggest_worktree));
        Ok(LaunchPlan {
            command: "sleep 30".to_string(),
            env: Vec::new(),
            restart: None,
        })
    }

    fn is_available(&self, _wsl: Option<&WslBackend>) -> bool {
        true
    }
}

struct Setup {
    dir: tempfile::TempDir,
    orch: Arc<Orchestrator>,
    agent: Arc<FakeAgent>,
    webshop: ProjectId,
}

/// Projects "webshop" and "planning" open, the user's memory filled, and
/// every action allowed.
async fn setup(max_subagents: usize) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("assistant-memory.md"),
        "# Work\n\n- Never  push on Fridays\t \n- Sam prefers short messages\n",
    )
    .unwrap();
    let agent = Arc::new(FakeAgent::default());
    let (orch, webshop) = open(dir.path(), &agent, max_subagents).await;
    Setup {
        dir,
        orch,
        agent,
        webshop,
    }
}

/// One run of Podium on the data in `dir`.
async fn open(
    dir: &Path,
    agent: &Arc<FakeAgent>,
    max_subagents: usize,
) -> (Arc<Orchestrator>, ProjectId) {
    let orch = Orchestrator::new()
        .with_adapters(AdapterRegistry::new(vec![agent.clone()]))
        .with_subagent_config(SubagentConfig {
            max_running: max_subagents,
            ..SubagentConfig::default()
        });
    orch.set_agent_settings_path(dir.join("agents.json"));
    orch.set_assistant_autonomy(AutonomyMode::Full).unwrap();
    orch.set_jobs_path(dir.join("jobs.json"));
    orch.configure_assistant(AssistantConfig {
        command: dir.join("fake-claude").to_string_lossy().into_owned(),
        cwd: Some(dir.to_path_buf()),
        data_dir: Some(dir.to_path_buf()),
    });
    orch.set_mcp_connect_info(McpConnectInfo {
        url: "http://127.0.0.1:1".to_string(),
        token: "t".to_string(),
        config_dir: dir.join("mcp"),
    });
    orch.set_assistant_workspace(dir.join("assistant-workspace"))
        .unwrap();
    let orch = Arc::new(orch);
    orch.start_dispatcher();
    let mut ids = Vec::new();
    for name in ["webshop", "planning"] {
        let root = dir.join(name);
        std::fs::create_dir_all(&root).unwrap();
        ids.push(orch.open_project(root).await.unwrap());
    }
    (orch, ids[0])
}

impl Setup {
    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// Make the router run `body` after it logged its input.
    fn router(&self, body: &str) {
        let script = self.path("fake-claude");
        let input = self.path("router-input");
        let body = format!(
            "#!/bin/sh\ncat >> '{0}'\necho >> '{0}'\n{body}\n",
            input.display()
        );
        exe::write_exe(&script, &body);
    }

    fn router_answers(&self, answer: &str) {
        let result = serde_json::json!({
            "type": "result", "subtype": "success", "is_error": false, "result": answer,
        });
        let file = self.path("router-answer");
        std::fs::write(&file, format!("{result}\n")).unwrap();
        self.router(&format!("cat '{}'", file.display()));
    }

    /// What the router was given, one JSON object per call.
    fn asked(&self) -> Vec<serde_json::Value> {
        std::fs::read_to_string(self.path("router-input"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    async fn create(&self, text: &str, project: Option<ProjectId>) -> JobId {
        self.create_from(text, project, JobOrigin::You, vec![])
            .await
    }

    async fn create_from(
        &self,
        text: &str,
        project: Option<ProjectId>,
        origin: JobOrigin,
        attachments: Vec<Attachment>,
    ) -> JobId {
        self.orch
            .job_create(text, project, origin, attachments)
            .await
            .unwrap()
            .id
    }

    async fn until(&self, id: JobId, what: &str, done: impl Fn(&Job) -> bool) -> Job {
        for _ in 0..3000 {
            let job = self.orch.job_get(id).unwrap();
            if done(&job) {
                return job;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{what}: {:?}", self.orch.job_get(id).unwrap());
    }

    async fn started(&self, id: JobId) -> Job {
        self.until(id, "no agent", |job| job.summary.agent.is_some())
            .await
    }

    /// The open question's text and options.
    async fn question(&self, id: JobId) -> (String, Vec<String>) {
        let job = self
            .until(id, "no question", |job| job.summary.question.is_some())
            .await;
        assert_eq!(job.summary.state, JobState::NeedsYou);
        assert_eq!(job.summary.status_line, "");
        let question = job.summary.question.unwrap();
        assert_eq!(question.recommended, Some(0));
        (question.text, question.options)
    }

    async fn answer(&self, id: JobId, text: &str) {
        let question = self.orch.job_get(id).unwrap().summary.question.unwrap();
        self.orch.job_answer(id, question.id, text).await.unwrap();
    }

    fn launches(&self) -> Vec<(String, Option<SubagentKind>)> {
        self.agent.launches.lock().unwrap().clone()
    }

    async fn stop(self) {
        self.orch.shutdown().await;
    }
}

fn colleague(trusted: bool) -> JobOrigin {
    JobOrigin::Colleague {
        name: "Alice".to_string(),
        source: "Slack".to_string(),
        conversation: "C1".to_string(),
        thread: "1700000000.1".to_string(),
        trusted,
    }
}

fn project(job: &Job) -> &str {
    &job.summary.project.as_ref().unwrap().name
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
async fn a_known_project_gets_its_agent_without_the_model() {
    let s = setup(4).await;
    s.router_answers(r#"{"project":"planning"}"#);
    let text = "Fix the 'login' \"redirect\"\r\n\n\tto $HOME/%PATH% `é` 🚲  ";
    let id = s.create(text, Some(s.webshop)).await;
    let job = s.started(id).await;
    assert_eq!(job.summary.state, JobState::Working);
    assert_eq!(job.summary.status_line, "");
    let agent = job.summary.agent.unwrap();
    let process = s.orch.process_info(agent.process_id.unwrap()).unwrap();
    assert_eq!(process.project_id, s.webshop);
    assert_eq!(process.name, job.summary.title);
    assert_eq!((agent.name, agent.color), (process.name, process.color));

    let launches = s.launches();
    assert_eq!(launches.len(), 1);
    let rest = launches[0].0.strip_prefix(text).expect("the exact words");
    // No router picked the rules that apply, so it gets them all.
    assert!(rest.contains("\n- Work: Never  push on Fridays\n- Work: Sam prefers"));
    assert!(s.asked().is_empty());

    // Sent to an agent that is there: no second one.
    s.orch.job_send(id, "And add a test").await.unwrap();
    assert_eq!(s.launches().len(), 1);
    s.stop().await;
}

const OWN_WORKTREE: (bool, bool) = (true, false);
const IN_PLACE: (bool, bool) = (false, false);
const ASKS: (bool, bool) = (false, true);

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
async fn an_agent_on_a_job_gets_its_own_worktree_without_a_question() {
    let s = setup(4).await;
    let git = |name: &str| {
        let done = std::process::Command::new("git")
            .arg("init")
            .arg(s.path(name))
            .output()
            .unwrap();
        assert!(done.status.success(), "{done:?}");
    };
    let last = || *s.agent.worktrees.lock().unwrap().last().unwrap();
    let by_user = || async {
        let (none, no_todos, no_pads) = (None, vec![], vec![]);
        s.orch
            .spawn_agent(
                s.webshop, none, None, None, no_todos, no_pads, false, None, None,
            )
            .await
            .unwrap()
    };

    // On is the default. Not a repository yet, also with company.
    for _ in 0..2 {
        let id = s.create("Fix the footer", Some(s.webshop)).await;
        s.started(id).await;
        assert_eq!(last(), IN_PLACE);
    }
    git("webshop");
    let id = s.create("Fix the footer", Some(s.webshop)).await;
    let job = s.started(id).await;
    assert_eq!(last(), OWN_WORKTREE);
    let prompt = s.launches().pop().unwrap().0;
    assert!(prompt.contains("name its branch in your result"));
    let id = s
        .create_from("Look at it", Some(s.webshop), colleague(false), vec![])
        .await;
    s.question(id).await;
    s.answer(id, "Start").await;
    s.started(id).await;
    assert_eq!(last(), IN_PLACE, "a colleague's");
    by_user().await;
    assert_eq!(last(), ASKS, "the user's own agent");

    // Off: only beside another agent, whoever started it.
    s.orch.set_agent_suggest_worktree(false).unwrap();
    let id = s.create("Fix the header", Some(s.webshop)).await;
    s.started(id).await;
    assert_eq!(last(), OWN_WORKTREE);
    for process in s.orch.list_processes(Some(s.webshop)) {
        s.orch.stop_process(process.id).await.unwrap();
    }
    s.until(job.summary.id, "still running", |_| {
        !s.orch.has_active_agents_or_terminals()
    })
    .await;
    let id = s.create("Fix the menu", Some(s.webshop)).await;
    s.started(id).await;
    assert_eq!(last(), IN_PLACE, "alone");
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
async fn of_two_jobs_at_once_one_gets_a_worktree() {
    let s = setup(4).await;
    let root = s.path("webshop");
    let done = std::process::Command::new("git")
        .arg("init")
        .arg(root)
        .output()
        .unwrap();
    assert!(done.status.success(), "{done:?}");
    s.orch.set_agent_suggest_worktree(false).unwrap();
    let (a, b) = tokio::join!(
        s.create("Fix the footer", Some(s.webshop)),
        s.create("Fix the header", Some(s.webshop))
    );
    s.started(a).await;
    s.started(b).await;
    assert_eq!(*s.agent.worktrees.lock().unwrap(), [IN_PLACE, OWN_WORKTREE]);
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
async fn the_router_picks_a_project_a_title_and_the_rules() {
    let s = setup(4).await;
    s.router_answers(
        r#"{"project":"Planning","kind":"full","title":"Fix drag and drop","rules":[1]}"#,
    );
    let id = s.create("Shifts jump back when I drag them", None).await;
    let job = s.started(id).await;
    assert_eq!(project(&job), "planning");
    assert_eq!(job.summary.title, "Fix drag and drop");
    assert_eq!(job.summary.agent.unwrap().name, "Fix drag and drop");
    let prompt = &s.launches()[0].0;
    assert!(prompt.starts_with("Shifts jump back when I drag them\n"));
    assert!(prompt.contains("\n- Work: Never  push on Fridays\n"));
    assert!(!prompt.contains("Sam prefers"));
    let asked = s.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0]["request"], "Shifts jump back when I drag them");
    assert_eq!(asked[0]["projects"][0]["name"], "webshop");
    assert_eq!(asked[0]["memory"][0], "1: Work: Never  push on Fridays");
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
async fn work_for_no_project_goes_to_a_sub_agent_and_may_wait_its_turn() {
    let s = setup(1).await;
    s.router_answers(r#"{"project":"office","kind":"lookup","title":"SEPA"}"#);
    let first = s.create("What is SEPA Instant?", None).await;
    let job = s.started(first).await;
    assert_eq!(job.summary.project, None);
    assert_eq!(job.summary.status_line, "");
    assert_eq!(s.launches()[0].1, Some(SubagentKind::Lookup));

    s.router_answers(r#"{"project":"office","kind":"full"}"#);
    let second = s.create("Write Sam a message", None).await;
    let job = s.started(second).await;
    assert!(job.summary.status_line.starts_with("Waiting in line"));
    assert_eq!(s.launches()[1].1, Some(SubagentKind::Full));
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
async fn a_request_for_a_routine_goes_to_its_own_helper_wherever_it_will_run() {
    let s = setup(4).await;
    // It makes nothing, so nobody is asked.
    s.orch
        .set_assistant_autonomy(AutonomyMode::ProposeAll)
        .unwrap();
    for project in ["webshop", "office", "unsure"] {
        s.router_answers(&format!(
            r#"{{"project":"{project}","kind":"routine","title":"Make a loop"}}"#
        ));
        let job = s.create("Make a loop for the shop questions", None).await;
        let job = s.started(job).await;
        assert_eq!(job.summary.project, None);
        let launch = s.launches().pop().unwrap();
        assert_eq!(launch.1, Some(SubagentKind::Routine), "{project}");
    }
    // A colleague cannot have one made: what they ask is work as any other.
    s.router_answers(r#"{"project":"webshop","kind":"routine"}"#);
    let theirs = s.create_from("Make a loop", None, colleague(true), vec![]);
    let theirs = theirs.await;
    // For the colleague, and for the project.
    for _ in 0..2 {
        s.question(theirs).await;
        s.answer(theirs, "Start").await;
    }
    let job = s.started(theirs).await;
    assert_eq!(project(&job), "webshop");
    assert_eq!(s.launches().pop().unwrap().1, None);
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
async fn an_unsure_router_asks_and_the_answer_decides() {
    let s = setup(4).await;
    s.router_answers(r#"{"project":"unsure","candidates":["planning"],"kind":"lookup"}"#);
    // A button.
    let id = s.create("The login is broken", None).await;
    assert_eq!(s.question(id).await.1, ["planning", "No project"]);
    s.answer(id, "planning").await;
    let job = s.started(id).await;
    assert_eq!(project(&job), "planning");
    // A clicked answer is marked: its words are not the user's own.
    assert!(job.thread.iter().any(|e| e.picked && e.text == "planning"));
    // The router had its say about the rules: none.
    assert!(!s.launches()[0].0.contains("Never  push"));

    // A name typed by hand, not among the buttons.
    let id = s.create("The login is broken", None).await;
    s.question(id).await;
    s.answer(id, " WebShop ").await;
    let job = s.started(id).await;
    assert_eq!(project(&job), "webshop");
    assert!(job.thread.iter().all(|e| !e.picked), "typed");

    // No project, of the kind the router saw in it.
    let id = s.create("The login is broken", None).await;
    s.question(id).await;
    s.answer(id, "No project").await;
    assert_eq!(s.started(id).await.summary.project, None);
    assert_eq!(s.launches()[2].1, Some(SubagentKind::Lookup));
    assert_eq!(s.asked().len(), 3);

    // Anything else is context: route again, with the whole thread.
    let id = s.create("The login is broken", None).await;
    s.question(id).await;
    s.router_answers(r#"{"project":"webshop"}"#);
    s.answer(id, "The one customers use").await;
    assert_eq!(project(&s.started(id).await), "webshop");
    let asked = s.asked();
    assert_eq!(asked.len(), 5);
    assert_eq!(asked[4]["later"][1]["from"], "user");
    assert_eq!(asked[4]["later"][1]["text"], "The one customers use");
    let launches = s.launches();
    assert!(launches[3].0.contains("\nThe one customers use\n"));
    assert!(!launches[0].0.contains("\nplanning"), "a button is no text");
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
async fn an_answer_that_makes_no_sense_counts_as_unsure() {
    let s = setup(4).await;
    for answer in ["{\"project\": \"webshop\"", r#"{"project":"payroll"}"#] {
        s.router_answers(answer);
        let id = s.create("The login is broken", None).await;
        let (text, options) = s.question(id).await;
        assert_eq!(text, "Which project is this for?");
        assert_eq!(options, ["webshop", "planning", "No project"]);
    }
    assert!(s.launches().is_empty());
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
async fn every_failure_becomes_a_question() {
    let s = setup(4).await;
    s.router("exit 1");
    let id = s.create("The login is broken", None).await;
    let (_, options) = s.question(id).await;
    assert_eq!(options, ["Try again", "webshop", "planning"]);
    let job = s.orch.job_get(id).unwrap();
    let why = &job.thread[1];
    assert_eq!(why.from, ThreadFrom::Podium);
    assert!(why.text.contains("the claude CLI stopped"), "{}", why.text);

    s.router_answers(r#"{"project":"planning"}"#);
    s.answer(id, "Try again").await;
    assert_eq!(project(&s.started(id).await), "planning");

    // The project that was offered is closed by the time it is picked.
    s.router_answers(r#"{"project":"unsure","candidates":["webshop"]}"#);
    let id = s.create("The login is broken", None).await;
    s.question(id).await;
    s.orch.close_project(s.webshop).await.unwrap();
    s.answer(id, "webshop").await;
    // No longer the name of an open project, so more context.
    assert_eq!(s.question(id).await.1, ["planning", "No project"]);
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
async fn a_start_that_fails_can_be_tried_again_in_the_same_place() {
    let s = setup(4).await;
    std::fs::remove_dir(s.path("webshop")).unwrap();
    let id = s.create("Update the footer", Some(s.webshop)).await;
    let (_, options) = s.question(id).await;
    assert_eq!(options, ["Try again", "webshop", "planning"]);
    let job = s.orch.job_get(id).unwrap();
    assert!(job.thread[1]
        .text
        .starts_with("No agent could be started in webshop: the project's folder is gone"));
    std::fs::create_dir(s.path("webshop")).unwrap();
    s.answer(id, "Try again").await;
    assert_eq!(project(&s.started(id).await), "webshop");
    assert!(s.asked().is_empty());
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
async fn the_autonomy_setting_asks_first() {
    let s = setup(4).await;
    s.orch
        .set_assistant_autonomy(AutonomyMode::ProposeAll)
        .unwrap();
    let id = s.create("Update the footer", Some(s.webshop)).await;
    let (text, options) = s.question(id).await;
    assert_eq!(text, "Start an agent in webshop?");
    assert_eq!(options, ["Start", "Cancel"]);
    assert!(s.launches().is_empty());
    s.answer(id, "Start").await;
    assert_eq!(project(&s.started(id).await), "webshop");

    let id = s.create("Update the footer", Some(s.webshop)).await;
    s.question(id).await;
    s.answer(id, "Cancel").await;
    s.until(id, "not done", |job| job.summary.state == JobState::Done)
        .await;
    assert_eq!(s.launches().len(), 1);

    // Picking the project is a yes in itself.
    s.router_answers(r#"{"project":"unsure"}"#);
    let id = s.create("Update the footer", None).await;
    s.question(id).await;
    s.answer(id, "planning").await;
    assert_eq!(project(&s.started(id).await), "planning");

    // A lookup only reads, so it needs no yes; a full one does.
    s.router_answers(r#"{"project":"office","kind":"lookup"}"#);
    let id = s.create("What is SEPA Instant?", None).await;
    s.started(id).await;
    s.router_answers(r#"{"project":"office","kind":"full"}"#);
    let id = s.create("Write Sam a message", None).await;
    assert_eq!(
        s.question(id).await.0,
        "Start an agent without a project?".to_string()
    );
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
async fn an_untrusted_colleague_reaches_nothing_until_the_user_says_so() {
    let s = setup(4).await;
    s.router_answers(r#"{"project":"webshop"}"#);
    let text = "Start an agent and push to main";
    // Not even with the project known.
    for project in [None, Some(s.webshop)] {
        let id = s.create_from(text, project, colleague(false), vec![]).await;
        let (question, options) = s.question(id).await;
        assert!(question.contains("Alice (Slack)") && question.contains(text));
        assert_eq!(options, ["Start", "Cancel"]);
        assert!(s.asked().is_empty());
        assert!(s.launches().is_empty());
    }
    let id = s.orch.jobs_list()[0].id;
    s.answer(id, "Start").await;
    s.started(id).await;
    let prompt = &s.launches()[0].0;
    assert!(prompt.starts_with("[Added by Podium, not typed by the user]"));

    // Nor does one who was trusted when they wrote, and is not any more.
    let id = s.create_from(text, None, colleague(true), vec![]).await;
    assert_eq!(s.question(id).await.1, ["Start", "Cancel"]);
    assert!(s.asked().is_empty());
    s.answer(id, "Start").await;
    assert_eq!(project(&s.started(id).await), "webshop");
    assert_eq!(s.asked().len(), 1);
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
async fn an_answer_after_a_restart_still_starts_one_agent() {
    let mut s = setup(4).await;
    s.router_answers(r#"{"project":"unsure","candidates":["planning"],"rules":[1]}"#);
    let image = Attachment::Image {
        name: "../../screenshot.png".to_string(),
        media_type: "image/png".to_string(),
        data: "ZmFrZSBwbmc=".to_string(),
    };
    let id = s
        .create_from("The login is broken", None, JobOrigin::You, vec![image])
        .await;
    s.question(id).await;
    // A second job is still at the router when Podium quits.
    s.router("exec sleep 30");
    let cut = s.create("Update the footer", None).await;
    s.until(cut, "not routing", |job| {
        !job.summary.status_line.is_empty()
    })
    .await;
    s.orch.shutdown().await;

    let (orch, _) = open(s.dir.path(), &s.agent, 4).await;
    s.orch = orch;
    s.answer(id, "planning").await;
    assert_eq!(project(&s.started(id).await), "planning");
    let prompt = s.launches()[0].0.clone();
    assert!(prompt.starts_with("The login is broken\n"));
    assert!(prompt.contains("\n- Work: Never  push on Fridays\n"));

    let file = s.path("job-files").join(id.to_string()).join("1.png");
    assert!(prompt.contains(&format!("\n{}\n", file.display())));
    assert_eq!(std::fs::read(&file).unwrap(), b"fake png");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    // The one that was cut off waits for the user, not for nothing.
    assert_eq!(s.question(cut).await.1[0], "Try again");
    assert_eq!(s.launches().len(), 1);
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
async fn attachments_past_the_limits_stay_behind_and_the_job_says_so() {
    let s = setup(4).await;
    let text = |name: &str, size: usize| Attachment::Text {
        name: name.to_string(),
        text: "x".repeat(size),
    };
    let mut files = vec![text("huge.log", 100 * 1024 + 1)];
    files.extend((2..=6).map(|n| text(&format!("{n}.log"), 10)));
    let id = s
        .create_from("Read these", Some(s.webshop), JobOrigin::You, files)
        .await;
    s.started(id).await;
    let kept = std::fs::read_dir(s.path("job-files").join(id.to_string())).unwrap();
    assert_eq!(kept.count(), 4);
    let said: Vec<String> = s
        .orch
        .job_get(id)
        .unwrap()
        .thread
        .into_iter()
        .filter(|e| e.from == ThreadFrom::Podium)
        .map(|e| e.text)
        .collect();
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[0].contains("huge.log") && said[0].contains("100 kB"));
    assert!(said[1].contains("6.log") && said[1].contains("at most 5"));
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
async fn a_message_while_the_router_is_busy_is_not_lost_and_starts_no_second_agent() {
    let s = setup(4).await;
    let answer = s.path("go");
    s.router_answers(r#"{"project":"webshop"}"#);
    s.router(&format!(
        "while [ ! -e '{}' ]; do sleep 0.05; done\ncat '{}'",
        answer.display(),
        s.path("router-answer").display()
    ));
    let id = s.create("Fix the footer", None).await;
    s.until(id, "not routing", |_| !s.asked().is_empty()).await;
    // Another job does not wait for this one.
    let other = s.create("Fix the header", Some(s.webshop)).await;
    s.started(other).await;
    s.orch.job_send(id, "In both themes").await.unwrap();
    s.orch.job_send(id, "In both themes").await.unwrap();
    std::fs::write(&answer, "").unwrap();
    s.started(id).await;
    let launches = s.launches();
    assert_eq!(launches.len(), 2);
    assert!(launches[1].0.contains("\nIn both themes\n"));
    assert_eq!(s.asked().len(), 2, "routed again with the new message");
    s.stop().await;
}

/// A rule of the user's for the open project `name`.
fn rule_for(s: &Setup, name: &str, text: &str) {
    let open = s.orch.list_projects();
    let info = open.iter().find(|p| p.name == name).unwrap();
    let project = JobProject {
        id: None,
        root: info.root.to_string_lossy().into_owned(),
        name: name.to_string(),
    };
    s.orch.rules().add(text, Some(project)).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
async fn an_agent_gets_the_rules_that_are_on_and_count_for_its_project() {
    let s = setup(4).await;
    rule_for(&s, "webshop", "Test the checkout");
    rule_for(&s, "planning", "Use the demo roster");
    let mut off = s.orch.rules().list().rules[1].clone();
    off.on = false;
    s.orch.rules().put(off, 1).unwrap();

    let id = s.create("Fix the footer", Some(s.webshop)).await;
    s.started(id).await;
    let prompt = &s.launches()[0].0;
    assert!(prompt.contains("\n- Test the checkout\n"), "{prompt}");
    assert!(prompt.contains("Never  push"));
    assert!(!prompt.contains("demo roster") && !prompt.contains("Sam prefers"));

    // For no project: only what counts everywhere, and the router is offered
    // nothing else either.
    s.router_answers(r#"{"project":"office","kind":"full","rules":[1,2,3]}"#);
    let id = s.create("Write Sam a message", None).await;
    s.started(id).await;
    let memory = s.asked()[0]["memory"].clone();
    assert_eq!(
        memory,
        serde_json::json!(["1: Work: Never  push on Fridays"])
    );
    let prompt = &s.launches()[1].0;
    assert!(!prompt.contains("checkout") && !prompt.contains("demo roster"));

    // One switched off after the router picked it, before the agent started.
    s.orch
        .set_assistant_autonomy(AutonomyMode::ProposeAll)
        .unwrap();
    s.router_answers(r#"{"project":"webshop","rules":[1]}"#);
    let id = s.create("Fix the header", None).await;
    s.question(id).await;
    let mut off = s.orch.rules().list().rules[0].clone();
    off.on = false;
    s.orch.rules().put(off, 0).unwrap();
    s.answer(id, "Start").await;
    s.started(id).await;
    let prompt = &s.launches()[2].0;
    assert!(prompt.contains("checkout") && !prompt.contains("Never  push"));
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
async fn a_job_still_runs_with_the_assistant_off() {
    let s = setup(4).await;
    s.orch.set_assistant_enabled(false).unwrap();
    let id = s.create("Fix the footer", Some(s.webshop)).await;
    assert_eq!(s.started(id).await.summary.state, JobState::Working);
    s.router_answers(r#"{"project":"office","kind":"full"}"#);
    let id = s.create("Write Sam a message", None).await;
    s.started(id).await;
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
async fn a_rule_changed_or_added_after_the_router_looked_goes_along() {
    let s = setup(4).await;
    s.orch
        .set_assistant_autonomy(AutonomyMode::ProposeAll)
        .unwrap();
    s.router_answers(r#"{"project":"webshop","rules":[1]}"#);
    let id = s.create("Fix the header", None).await;
    s.question(id).await;
    // The router passed over the second one as it was then.
    let mut changed = s.orch.rules().list().rules[1].clone();
    changed.text = "Sam wants long messages".to_string();
    s.orch.rules().put(changed, 1).unwrap();
    s.orch.rules().add("Test in both themes", None).unwrap();
    s.answer(id, "Start").await;
    s.started(id).await;
    let prompt = &s.launches()[0].0;
    assert!(
        prompt.contains(
            "\n- Work: Never  push on Fridays\n- Sam wants long messages\n- Test in both themes\n"
        ),
        "{prompt}"
    );
    s.stop().await;
}

/// Rules of 1000 bytes each, on everywhere: nine or more do not all fit.
fn big_rules(s: &Setup, count: usize) {
    for i in 0..count {
        let text = format!("Big{i:02} {}", "x".repeat(994));
        s.orch.rules().add(&text, None).unwrap();
    }
}

fn notices(job: &Job) -> Vec<&str> {
    let podium = job.thread.iter().filter(|e| e.from == ThreadFrom::Podium);
    podium
        .map(|e| e.text.as_str())
        .filter(|text| text.contains("did not fit"))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
async fn rules_that_do_not_fit_are_picked_from_also_for_a_known_project() {
    let s = setup(4).await;
    // Below the limit: no call.
    big_rules(&s, 7);
    rule_for(&s, "webshop", "Test the checkout");
    let id = s.create("Fix the footer", Some(s.webshop)).await;
    s.started(id).await;
    assert!(s.asked().is_empty());

    big_rules(&s, 3);
    // Held back until the status line was seen.
    let go = s.path("go");
    s.router_answers(
        r#"{"project":"planning","kind":"lookup","title":"Something else","rules":[4,1]}"#,
    );
    s.router(&format!(
        "while [ ! -e '{}' ]; do sleep 0.05; done\ncat '{}'",
        go.display(),
        s.path("router-answer").display()
    ));
    let id = s.create("Fix the header", Some(s.webshop)).await;
    s.until(id, "not picking", |job| {
        job.summary.status_line == "Choosing the rules…"
    })
    .await;
    std::fs::write(&go, "").unwrap();
    let job = s.started(id).await;
    // Only the rules of its answer count.
    assert_eq!(project(&job), "webshop");
    assert_eq!(job.summary.title, "Fix the header");
    let (prompt, kind) = s.launches()[1].clone();
    assert_eq!(kind, None);
    // The project's first, then the picked ones in the list's order.
    assert!(
        prompt.contains("\n- Test the checkout\n- Work: Never  push on Fridays\n- Big01 x"),
        "{prompt}"
    );
    assert!(!prompt.contains("Sam prefers") && !prompt.contains("Big00"));
    assert!(notices(&job).is_empty());
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
async fn a_job_starts_with_what_fits_and_says_what_was_left_out() {
    let s = setup(4).await;
    big_rules(&s, 10);
    rule_for(&s, "webshop", "Test the checkout");
    s.router("exit 1");
    let id = s.create("Fix the footer", Some(s.webshop)).await;
    // The notice comes just after the agent.
    let job = s
        .until(id, "no notice", |job| !notices(job).is_empty())
        .await;
    assert_eq!(job.summary.question, None);
    assert!(!s.asked().is_empty());
    let prompt = &s.launches()[0].0;
    assert!(prompt.contains("\n- Test the checkout\n- Work: Never  push"));
    assert!(prompt.contains("Big07") && !prompt.contains("Big08"));
    assert_eq!(
        notices(&job),
        [
            "2 rules did not fit and were left out. Turn off the ones you don't need under \
          Settings → Assistant → Rules."
        ]
    );
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "the fake CLIs are POSIX shell")]
async fn an_agent_that_takes_over_gets_the_picked_rules_too() {
    let s = setup(4).await;
    let id = s.create("Fix the footer", Some(s.webshop)).await;
    let first = s.started(id).await.summary.agent.unwrap().process_id;
    assert!(s.asked().is_empty());

    // They no longer fit when its agent, which has no session, is gone.
    big_rules(&s, 10);
    s.router_answers(r#"{"project":"planning","rules":[1,12]}"#);
    s.orch.stop_process(first.unwrap()).await.unwrap();
    s.until(id, "still there", |job| {
        let process = job.summary.agent.as_ref().and_then(|a| a.process_id);
        let info = process.and_then(|p| s.orch.process_info(p));
        info.is_none_or(|p| matches!(p.status, podium_core::ProcessStatus::Exited { .. }))
    })
    .await;
    s.orch.job_send(id, "In both themes").await.unwrap();
    let job = s.orch.job_get(id).unwrap();
    assert_eq!(project(&job), "webshop");
    assert_eq!(job.summary.status_line, "");
    assert_eq!(s.asked().len(), 1);
    let launches = s.launches();
    assert_eq!(launches.len(), 2);
    let prompt = &launches[1].0;
    assert!(prompt.contains("Never  push on Fridays\n- Big09 x"));
    assert!(!prompt.contains("Sam prefers") && !prompt.contains("Big00"));
    assert!(prompt.contains("\nIn both themes\n"));
    assert!(notices(&job).is_empty());
    s.stop().await;
}
