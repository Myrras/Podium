//! Integration tests for the one-shot CLI subcommands (`podium todo-title`,
//! `podium scratchpad-create`) against a real MCP server on an ephemeral port.

use std::sync::Arc;

use podium_core::agent::{AgentAdapter, AgentLaunchCtx, LaunchPlan};
use podium_core::mcp::{self, cli};
use podium_core::{AdapterRegistry, CoreResult, Orchestrator};

/// Same stand-in as `tests/mcp_server.rs`: an agent that just sleeps.
struct FakeAgentAdapter;

impl AgentAdapter for FakeAgentAdapter {
    fn id(&self) -> &'static str {
        "fake"
    }

    fn display_name(&self) -> &'static str {
        "Fake"
    }

    fn binary(&self) -> &'static str {
        "fake-agent"
    }

    fn build_launch(&self, _ctx: &AgentLaunchCtx) -> CoreResult<LaunchPlan> {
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

#[cfg_attr(
    windows,
    ignore = "spawns a fake agent binary; see FakeAgentAdapter in tests/mcp_server.rs"
)]
#[tokio::test(flavor = "multi_thread")]
async fn todo_title_prints_the_open_todo_assigned_to_the_process() {
    let dir = tempfile::tempdir().expect("tempdir");
    let project_dir = tempfile::tempdir().expect("project dir");
    let orch = Arc::new(
        Orchestrator::new().with_adapters(AdapterRegistry::new(vec![Arc::new(FakeAgentAdapter)])),
    );
    let server = mcp::start(Arc::clone(&orch), dir.path().join("mcp"))
        .await
        .expect("mcp server starts");
    let server_json = dir.path().join("mcp").join("server.json");
    let project_id = orch
        .open_project(project_dir.path().to_path_buf())
        .await
        .expect("open project");
    let todo = orch
        .add_todo(project_id, "Wire up the fictional OAuth flow", None)
        .expect("add todo");
    let agent = orch
        .spawn_agent(
            project_id,
            Some("fake".to_string()),
            None,
            None,
            vec![todo.id],
            vec![],
            false,
            None,
            None,
        )
        .await
        .expect("spawn agent");

    assert_eq!(
        cli::todo_title(server_json.clone(), &agent.to_string()).await,
        Some("Wire up the fictional OAuth flow".to_string())
    );
    // Done to-dos and unknown processes print nothing.
    orch.set_todo_done(project_id, todo.id, true)
        .expect("complete todo");
    assert_eq!(
        cli::todo_title(server_json.clone(), &agent.to_string()).await,
        None
    );
    assert_eq!(cli::todo_title(server_json, "not-a-process").await, None);

    server.stop();
    orch.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn scratchpad_create_titles_the_pad_and_fills_it_from_the_body() {
    let dir = tempfile::tempdir().expect("tempdir");
    let project_dir = tempfile::tempdir().expect("project dir");
    let orch = Arc::new(Orchestrator::new());
    let server = mcp::start(Arc::clone(&orch), dir.path().join("mcp"))
        .await
        .expect("mcp server starts");
    let server_json = dir.path().join("mcp").join("server.json");
    let project_id = orch
        .open_project(project_dir.path().to_path_buf())
        .await
        .expect("open project");

    let id = cli::scratchpad_create(
        server_json.clone(),
        &project_id.to_string(),
        "Session notes",
        "line one\nline two\nline three\n",
    )
    .await
    .expect("scratchpad created");
    let pads = orch.list_scratchpads(project_id).expect("list scratchpads");
    let pad = pads
        .iter()
        .find(|p| p.id.to_string() == id)
        .expect("created pad listed");
    assert_eq!(pad.title, "Session notes");
    assert_eq!(
        pad.content,
        "# Session notes\n\nline one\nline two\nline three\n"
    );

    let err = cli::scratchpad_create(server_json, "not-a-project", "x", "")
        .await
        .expect_err("bad project id fails");
    assert!(!err.is_empty());

    server.stop();
}

#[tokio::test]
async fn without_a_running_podium_todo_title_is_empty_and_scratchpad_create_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = dir.path().join("mcp").join("server.json");
    assert_eq!(cli::todo_title(missing.clone(), "any").await, None);
    assert_eq!(
        cli::scratchpad_create(missing, "any", "x", "").await,
        Err("Podium is not running".to_string())
    );
}
