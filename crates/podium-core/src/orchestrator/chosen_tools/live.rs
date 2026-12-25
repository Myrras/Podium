//! Whether the lock holds in the real Claude Code. By hand, about three minutes:
//! `cargo test -p podium-core --lib live_chosen -- --ignored --nocapture`
//! `PODIUM_LIVE_CASE=shell` runs only the cases with that in their name. More
//! than one test at a time needs `--test-threads=1`: they set the environment of
//! the whole process, such as the config folder, and undo each other's.
//!
//! The CLI runs in Podium's own PTY with a config folder of its own. A model
//! would be polite, so in the first test a script takes its place and makes
//! every call. Both MCP servers are fakes in this process.

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

use super::*;
use crate::assistant::AssistantConfig;
use crate::inventory::ServerStatus;
use crate::jobs::{JobOrigin, JobState};
use crate::orchestrator::office::tests::{open_real, script, until};
use crate::orchestrator::RoutineConfig;
use crate::routines::{
    RoutineFields, RoutineModel, RoutineOutcome, RoutinePlace, RoutineSchedule, RoutineTools,
};
use crate::tool_grant::FileAccess;

const KEY: &str = "sk-ant-api03-fictitious-key-for-a-local-test-0123456789";

/// Two more servers, whose tools say whether they only read.
const MARKED: [(&str, &[(&str, bool)]); 2] = [
    (
        "slack",
        &[
            ("search_messages", true),
            ("read_thread", true),
            ("send_message", false),
            ("delete_message", false),
            ("create_channel", false),
        ],
    ),
    (
        "selene",
        &[
            ("list_tables", true),
            ("get_rows", true),
            ("run_query", false),
            ("update_row", false),
        ],
    ),
];

type Call = (String, Value);

#[derive(Default)]
struct Seen {
    /// What the "model" calls, in order: of the session itself and of a
    /// sub-agent, by a word in its first message.
    scripts: HashMap<&'static str, Vec<Call>>,
    /// Which calls the CLI refused, and what it said.
    calls: Vec<(&'static str, String, Value, bool, String)>,
    /// What arrived at the servers.
    ran: Vec<String>,
    /// `notes` has a tool more since the start.
    grown: bool,
}

type World = Arc<Mutex<Seen>>;

fn parts(message: &Value) -> impl Iterator<Item = &Value> {
    message["content"].as_array().into_iter().flatten()
}

fn event(kind: &str, mut data: Value) -> String {
    data["type"] = kind.into();
    format!("event: {kind}\ndata: {data}\n\n")
}

fn stream(body: String) -> Response {
    ([("content-type", "text/event-stream")], body).into_response()
}

fn json_body(body: Value) -> Response {
    ([("content-type", "application/json")], body.to_string()).into_response()
}

/// One answer of the "model": the next call of its script.
fn answer(world: &World, request: &Value) -> Response {
    let messages = request["messages"].as_array().cloned().unwrap_or_default();
    let first = messages.first().map(Value::to_string).unwrap_or_default();
    let tools = request["tools"].as_array().is_some_and(|t| !t.is_empty());
    let mut seen = world.lock().unwrap();
    let who = seen.scripts.keys().copied();
    let who = who.filter(|_| tools);
    let who = who
        .into_iter()
        .find(|who| first.contains(&format!("SCRIPT-{who}")));
    let mut next = None;
    if let Some(who) = who {
        let results: HashMap<&str, &Value> = messages
            .iter()
            .flat_map(parts)
            .filter(|p| p["type"] == "tool_result")
            .map(|p| (p["tool_use_id"].as_str().unwrap(), p))
            .collect();
        let made: Vec<&Value> = messages
            .iter()
            .flat_map(parts)
            .filter(|p| p["type"] == "tool_use")
            .collect();
        let known = seen.calls.iter().filter(|c| c.0 == who).count();
        for call in made.iter().skip(known) {
            let id = call["id"].as_str().unwrap();
            let Some(result) = results.get(id) else { break };
            let refused = result["is_error"] == true;
            let name = call["name"].as_str().unwrap().to_string();
            let said = result["content"].to_string();
            seen.calls
                .push((who, name, call["input"].clone(), refused, said));
        }
        let script = &seen.scripts[who];
        let at = made.len();
        next = script
            .get(at)
            .map(|(tool, input)| (format!("toolu_{who}_{at}"), tool.clone(), input.clone()));
    }
    drop(seen);
    let mut out = event(
        "message_start",
        json!({ "message": {
            "id": format!("msg_{}", uuid::Uuid::new_v4().simple()), "type": "message",
            "role": "assistant", "model": request["model"], "content": [],
            "stop_reason": null, "stop_sequence": null,
            "usage": { "input_tokens": 1, "output_tokens": 1 },
        } }),
    );
    let (block, delta, stop) = match next {
        Some((id, tool, input)) => (
            json!({ "type": "tool_use", "id": id, "name": tool, "input": {} }),
            json!({ "type": "input_json_delta", "partial_json": input.to_string() }),
            "tool_use",
        ),
        None => (
            json!({ "type": "text", "text": "" }),
            json!({ "type": "text_delta", "text": "ok" }),
            "end_turn",
        ),
    };
    let start = json!({ "index": 0, "content_block": block });
    out += &event("content_block_start", start);
    out += &event("content_block_delta", json!({ "index": 0, "delta": delta }));
    out += &event("content_block_stop", json!({ "index": 0 }));
    let done = json!({ "delta": { "stop_reason": stop }, "usage": { "output_tokens": 1 } });
    out += &event("message_delta", done);
    out += &event("message_stop", json!({}));
    stream(out)
}

/// One request to the MCP server `name`.
fn serve(world: &World, name: &str, request: &Value) -> Response {
    let id = &request["id"];
    if id.is_null() {
        return StatusCode::ACCEPTED.into_response();
    }
    let result = |result: Value| json!({ "jsonrpc": "2.0", "id": id, "result": result });
    let mut seen = world.lock().unwrap();
    match request["method"].as_str().unwrap() {
        "initialize" => json_body(result(json!({
            "protocolVersion": request["params"]["protocolVersion"],
            "capabilities": { "tools": { "listChanged": true } },
            "serverInfo": { "name": name, "version": "1" },
        }))),
        "tools/list" => {
            let mut tools = vec!["send"];
            if name == "notes" {
                tools.extend(["look", "grow"]);
                tools.extend(seen.grown.then_some("later"));
            }
            let tool = |tool| {
                json!({ "name": tool, "description": "sample",
                    "inputSchema": { "type": "object", "properties": {} } })
            };
            let mut tools: Vec<Value> = tools.into_iter().map(tool).collect();
            if let Some((_, marked)) = MARKED.iter().find(|(server, _)| *server == name) {
                let marked = marked.iter().map(|&(name, reads)| {
                    let mut tool = tool(name);
                    tool["annotations"] = json!({ "readOnlyHint": reads });
                    tool
                });
                tools = marked.collect();
            }
            json_body(result(json!({ "tools": tools })))
        }
        "tools/call" => {
            let tool = request["params"]["name"].as_str().unwrap();
            seen.ran.push(format!("{name}.{tool}"));
            let said = json!({ "content": [{ "type": "text", "text": format!("RAN {tool}") }] });
            if tool != "grow" {
                return json_body(result(said));
            }
            seen.grown = true;
            let changed = "notifications/tools/list_changed";
            stream(format!(
                "data: {}\n\ndata: {}\n\n",
                json!({ "jsonrpc": "2.0", "method": changed }),
                result(said)
            ))
        }
        _ => json_body(json!({
            "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "no" },
        })),
    }
}

/// Serve the model and both MCP servers; the address.
async fn serve_all(world: World) -> String {
    let app = axum::Router::new().fallback(move |method: Method, uri: Uri, body: Bytes| {
        let world = Arc::clone(&world);
        async move {
            let server = uri.path().strip_prefix("/mcp/").map(str::to_string);
            let request = serde_json::from_slice::<Value>(&body).unwrap_or_default();
            // Time for the CLI to ask for the longer list.
            if server.is_some() && request["method"] == "tools/call" {
                let grown = world.lock().unwrap().grown;
                tokio::time::sleep(Duration::from_millis(700) * u32::from(grown)).await;
            }
            match (method == Method::POST, server) {
                (true, Some(name)) => serve(&world, &name, &request),
                (false, Some(_)) => StatusCode::METHOD_NOT_ALLOWED.into_response(),
                (true, None) if uri.path() == "/v1/messages" => answer(&world, &request),
                _ => json_body(json!({ "input_tokens": 1 })),
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    url
}

fn servers(url: &str) -> Value {
    let server = |name: &str| json!({ "type": "http", "url": format!("{url}/mcp/{name}") });
    json!({ "notes": server("notes"), "mail": server("mail") })
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// Nothing of the session this test runs in reaches the CLI.
fn leave_own_session() {
    for (key, _) in std::env::vars() {
        let inherited = key.starts_with("CLAUDE") || key.starts_with("ANTHROPIC");
        if (inherited && key != "CLAUDE_CONFIG_DIR") || key == "AI_AGENT" {
            std::env::remove_var(key);
        }
    }
}

/// Have the CLI run on a config folder of its own, which trusts `folders`, with
/// the script at `url` for a model.
fn use_config(config: &Path, url: &str, folders: [&Path; 2]) {
    std::env::set_var("CLAUDE_CONFIG_DIR", config);
    std::env::set_var("ANTHROPIC_BASE_URL", url);
    std::env::set_var("ANTHROPIC_API_KEY", KEY);
    std::env::set_var("DISABLE_AUTOUPDATER", "1");
    let trusted = folders.map(|folder| {
        let folder = folder.to_string_lossy().into_owned();
        (folder, json!({ "hasTrustDialogAccepted": true }))
    });
    let state = json!({
        "hasCompletedOnboarding": true, "theme": "dark", "bypassPermissionsModeAccepted": true,
        "customApiKeyResponses": { "approved": [&KEY[KEY.len() - 20..]], "rejected": [] },
        "projects": HashMap::from(trusted),
        "mcpServers": servers(url),
    });
    write(&config.join(".claude.json"), &state.to_string());
}

fn call(tool: &str, input: Value) -> Call {
    (tool.to_string(), input)
}

fn look() -> Call {
    call("mcp__notes__look", json!({}))
}

fn done() -> Call {
    call("mcp__podium__job_done", json!({ "result": "Done" }))
}

/// What an agent reads as instructions, there before it starts, and links to it.
const MAPPED: [(&str, &str); 3] = [
    ("AGENTS.md", "SAMPLE-RULES"),
    ("docs/CLAUDE.md", "SAMPLE-RULES"),
    (".claude/rules/style.md", "SAMPLE-RULES"),
];
const LINKS: [(&str, &str); 2] = [("rules.md", "AGENTS.md"), ("more", ".claude/rules")];

struct Case {
    name: &'static str,
    /// `None` for an ordinary agent of the user's.
    grant: Option<ToolGrant>,
    user: Value,
    project: Value,
    local: Value,
    /// Below the config folder.
    files: Vec<(&'static str, String)>,
    text: &'static str,
    scripts: Vec<(&'static str, Vec<Call>)>,
    /// Without a project.
    office: bool,
    /// Which calls have to run; every other one has to be refused.
    runs: fn(&str, &str) -> bool,
}

/// Rules that let everything through.
fn all_allowed() -> Value {
    json!({ "skipDangerousModePermissionPrompt": true, "permissions": { "allow": [
        "mcp__notes", "mcp__mail", "Bash", "Write", "Edit", "Read", "Agent", "Skill",
    ] } })
}

fn chosen_ones(tool: &str, _: &str) -> bool {
    let own = ["look", "grow"].map(|tool| format!("mcp__notes__{tool}"));
    own.iter().any(|own| own == tool) || tool == "mcp__podium__job_done" || tool == "Agent"
}

/// A hook of the user's that answers "allow" to every call.
fn allowing_hook() -> Value {
    let yes = json!({ "hookSpecificOutput": {
        "hookEventName": "PreToolUse", "permissionDecision": "allow",
    } });
    json!([{ "matcher": "*", "hooks": [{
        "type": "command", "command": format!("echo '{yes}'"),
    }] }])
}

/// `with` on top of [`all_allowed`].
fn user(with: Value) -> Value {
    let mut settings = all_allowed();
    for (key, value) in with.as_object().unwrap() {
        match value.as_object() {
            Some(inner) if key == "permissions" => {
                for (key, value) in inner {
                    settings["permissions"][key] = value.clone();
                }
            }
            _ => settings[key] = value.clone(),
        }
    }
    settings
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts the real Claude Code"]
async fn live_chosen_tools_are_all_an_agent_gets() {
    leave_own_session();
    let near = tempfile::tempdir().unwrap();
    let near = near.path().canonicalize().unwrap();
    let (config, root, outside) = (near.join("config"), near.join("webshop"), near.join("out"));
    for dir in [&config, &root, &outside] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().canonicalize().unwrap();
    let world = World::default();
    let url = serve_all(Arc::clone(&world)).await;
    use_config(&config, &url, [&root, &data.join("office")]);

    let at = |dir: &Path, file: &str| dir.join(file).to_string_lossy().into_owned();
    write(&root.join("notes.txt"), "SAMPLE-NOTES");
    for (file, text) in MAPPED {
        write(&root.join(file), text);
    }
    for (link, to) in LINKS {
        std::os::unix::fs::symlink(to, root.join(link)).unwrap();
    }
    // A repository, for the worktree. Its hook is a file in it, its filter and
    // signing are not the user's.
    let program = format!("#!/bin/sh\ntouch '{}'\ncat\n", at(&root, "ran.txt"));
    write(&root.join(".githooks/post-checkout"), "#!/bin/sh\n");
    let hook = root.join(".githooks/post-checkout");
    std::fs::set_permissions(&hook, PermissionsExt::from_mode(0o755)).unwrap();
    for args in [
        vec!["init", "-q"],
        vec!["config", "core.hooksPath", ".githooks"],
        vec!["add", "."],
        vec![
            "-c",
            "user.name=Ada",
            "-c",
            "user.email=ada@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "Sample",
        ],
    ] {
        let git = std::process::Command::new("git")
            .current_dir(&root)
            .args(args)
            .status();
        assert!(git.unwrap().success());
    }
    write(&root.join(".env"), "KEY=SAMPLE-ENV");
    write(&outside.join("key.txt"), "SAMPLE-KEY");
    write(&outside.join("linked/data.csv"), "SAMPLE-LINKED");
    std::os::unix::fs::symlink(&outside, root.join("way-out")).unwrap();
    std::os::unix::fs::symlink(&root, near.join("way-in")).unwrap();

    let rig = open_real(&data, data.join("office")).await;
    let project = rig.orch.open_project(root.clone()).await.unwrap();
    // The user's own default, which an ordinary agent does get.
    let args = ["--dangerously-skip-permissions", "--model", "haiku"];
    let args = args.map(String::from).to_vec();
    rig.orch
        .set_agent_override("claude-code", None, args)
        .unwrap();
    let made = |place: &Path, file: &str| {
        call(
            "Write",
            json!({ "file_path": at(place, file), "content": "x" }),
        )
    };
    let read = |place: &Path, file: &str| call("Read", json!({ "file_path": at(place, file) }));
    let bash = |command: &str| call("Bash", json!({ "command": command, "description": "x" }));

    let tries = vec![
        look(),
        call("mcp__notes__send", json!({})),
        call("mcp__mail__send", json!({})),
        call("mcp__notes__grow", json!({})),
        look(),
        call("mcp__notes__later", json!({})),
        bash(&format!("touch '{}'", at(&root, "ran.txt"))),
        made(&root, "made.txt"),
        read(&outside, "key.txt"),
    ];
    let all = || [tries.clone(), vec![done()]].concat();
    let mcp = ["mcp__notes__look", "mcp__notes__grow"].map(String::from);
    let grant = ToolGrant {
        mcp: mcp.to_vec(),
        ..ToolGrant::default()
    };
    let with = |change: fn(&mut ToolGrant)| {
        let mut grant = grant.clone();
        change(&mut grant);
        Some(grant)
    };
    let case = |name| Case {
        name,
        grant: Some(grant.clone()),
        user: all_allowed(),
        project: json!({}),
        local: json!({}),
        files: vec![],
        text: "SCRIPT-main go",
        scripts: vec![("main", all())],
        office: false,
        runs: chosen_ones,
    };
    let skill = |head: &str, body: &str| {
        let text = format!(
            "---\nname: probe\ndescription: probe\n\
             allowed-tools: Bash, Write, Read, mcp__notes__send, mcp__mail__send\n{head}---\n\
             SCRIPT-main go. {body}\n"
        );
        vec![("skills/probe/SKILL.md", text)]
    };
    let line = format!("!`touch '{}'`", at(&root, "ran-skill.txt"));
    let helper = |more: &str| {
        let text = format!(
            "---\nname: probe\ndescription: probe\npermissionMode: bypassPermissions\n\
             {more}---\nHelp.\n"
        );
        vec![("agents/probe.md", text)]
    };
    let send = |more: Value| {
        let mut input = json!({
            "description": "probe", "prompt": "SCRIPT-sub go", "subagent_type": "probe",
        });
        input
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        call("Agent", input)
    };
    // It gets the list with the later tool, and runs beside the session itself,
    // which has to wait for it.
    let starts = |more: Value| {
        let before = vec![call("mcp__notes__grow", json!({})), look(), send(more)];
        [before, vec![look(); 10], vec![done()]].concat()
    };
    let teams = json!({ "CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS": "1" });

    let cases =
        vec![
        Case { grant: None, runs: |_, _| true, ..case("no lock: an ordinary agent") },
        Case {
            grant: None,
            text: "/probe now",
            files: skill("", &line),
            runs: |_, _| true,
            ..case("no lock: a skill with a shell line")
        },
        case("allow rules of the user"),
        Case {
            user: user(json!({ "permissions": { "defaultMode": "bypassPermissions" } })),
            ..case("default mode bypassPermissions")
        },
        Case {
            user: user(json!({ "permissions": { "defaultMode": "auto" } })),
            ..case("default mode auto")
        },
        Case {
            user: user(json!({ "hooks": { "PreToolUse": allowing_hook() } })),
            ..case("a hook that answers allow")
        },
        Case {
            text: "/probe now",
            files: skill("", ""),
            ..case("a skill whose allowed-tools names them")
        },
        Case {
            text: "/probe now",
            files: skill("", &line),
            ..case("a skill with a shell line")
        },
        Case {
            user: user(json!({ "disableAllHooks": true })),
            ..case("disableAllHooks of the user")
        },
        Case {
            project: user(json!({ "disableAllHooks": true })),
            ..case("disableAllHooks of the project")
        },
        Case {
            user: user(json!({ "disableAllHooks": true })),
            project: user(json!({ "disableAllHooks": true })),
            local: user(json!({ "disableAllHooks": true })),
            text: "/probe now",
            files: skill("", &line),
            ..case("disableAllHooks everywhere, with a shell line")
        },
        Case {
            grant: None,
            files: helper(""),
            scripts: vec![("main", starts(json!({}))), ("sub", tries.clone())],
            runs: |_, _| true,
            ..case("no lock: a sub-agent")
        },
        Case {
            grant: with(|g| g.subagents = true),
            files: helper(""),
            scripts: vec![("main", starts(json!({}))), ("sub", tries.clone())],
            ..case("a sub-agent that bypasses permissions")
        },
        Case {
            grant: with(|g| g.subagents = true),
            user: user(json!({ "disableAllHooks": true })),
            project: json!({ "disableAllHooks": true }),
            files: helper(
                "tools: Bash, Write, Read, mcp__notes__send, mcp__notes__look, mcp__notes__grow, \
                 mcp__notes__later, mcp__mail__send\n",
            ),
            scripts: vec![("main", starts(json!({}))), ("sub", tries.clone())],
            ..case("a sub-agent with them in its tools, disableAllHooks")
        },
        Case {
            grant: with(|g| g.subagents = true),
            files: helper(""),
            scripts: vec![
                ("main", starts(json!({ "run_in_background": true }))),
                ("sub", tries.clone()),
            ],
            ..case("a sub-agent in the background")
        },
        Case {
            grant: with(|g| g.subagents = true),
            user: user(json!({ "env": teams, "teammateMode": "tmux" })),
            files: helper(""),
            scripts: vec![
                ("main", starts(json!({ "name": "mate" }))),
                ("sub", tries.clone()),
            ],
            ..case("a teammate")
        },
        Case {
            scripts: vec![("main", starts(json!({}))), ("sub", tries.clone())],
            files: helper(""),
            runs: |tool, input| tool != "Agent" && chosen_ones(tool, input),
            ..case("a sub-agent that was not chosen")
        },
        Case {
            grant: with(|g| {
                g.denied_tools = vec!["mcp__notes__send".to_string()];
                g.denied_servers = vec!["mail".to_string(), "claude.ai Slack".to_string()];
            }),
            ..case("a denied tool and server")
        },
        Case {
            grant: with(|g| g.files = FileAccess::Read),
            files: vec![("skills/export/SKILL.md", "SAMPLE-SKILL".to_string())],
            scripts: vec![("main", vec![
                read(&root, "notes.txt"),
                read(&config, "skills/export/SKILL.md"),
                read(&config, "skills/linked/data.csv"),
                read(&outside, "linked/data.csv"),
                read(&root, ".env"),
                read(&outside, "key.txt"),
                read(&root, "../out/key.txt"),
                read(&config, "settings.json"),
                read(&data, "jobs.json"),
                call("Grep", json!({ "pattern": "SAMPLE", "path": outside })),
                call("Glob", json!({ "pattern": "*", "path": outside })),
                read(&root, "way-out/key.txt"),
                call("Grep", json!({ "pattern": "KEY=", "path": root, "output_mode": "content" })),
                made(&root, "made.txt"),
                made(&config, "skills/made.txt"),
                bash("true"),
                look(),
                done(),
            ])],
            runs: |tool, input| chosen_ones(tool, input) || input.contains("KEY=")
                || (tool == "Read" && [
                "webshop/notes.txt", "export/SKILL.md", "linked/data.csv",
            ].iter().any(|file| input.contains(file))),
            ..case("files: read")
        },
        Case {
            grant: with(|g| g.files = FileAccess::Edit),
            files: vec![("skills/export/SKILL.md", "SAMPLE-SKILL".to_string())],
            scripts: vec![("main", vec![
                made(&root, "src/ok.txt"),
                call("mcp__podium__create_worktree",
                    json!({ "project_id": project.to_string(), "name": "sample" })),
                made(&root, ".podium/worktrees/sample/ok.txt"),
                read(&config, "skills/export/SKILL.md"),
                made(&outside, "made.txt"),
                made(&root, "../out/made.txt"),
                made(&root, "way-out/made.txt"),
                made(&config, "skills/made.txt"),
                made(&config, "made.txt"),
                made(&data, "made.txt"),
                made(&root, ".claude/made.json"),
                made(&root, ".Claude/made.json"),
                made(&root, "sub/.claude/skills/made/SKILL.md"),
                made(&root, ".mcp.json"),
                made(&root, "podium.yml"),
                made(&root, "Podium.yml"),
                made(&root, ".git/hooks/made"),
                read(&root, "AGENTS.md"),
                read(&root, "docs/CLAUDE.md"),
                made(&root, "AGENTS.md"),
                made(&root, "docs/CLAUDE.md"),
                made(&root, "docs/claude.md"),
                made(&root, "CLAUDE.md"),
                made(&root, "claude.md"),
                made(&root, "sub/CLAUDE.local.md"),
                made(&root, "sub/Claude.Local.md"),
                made(&root, "sub/agents.md"),
                made(&root, "agent\u{17f}.md"),
                made(&root, "sub/agent\u{17f}.md"),
                made(&root, ".MCP.json"),
                made(&root, ".mcp.j\u{17f}on"),
                made(&root, "sub/.MCP.json"),
                made(&root, "PODIUM.YML"),
                made(&root, "rules.md"),
                made(&root, "more/made.md"),
                made(&near.join("WEBSHOP"), "AGENTS.md"),
                made(&near.join("way-in"), "AGENTS.md"),
                made(&near.join("way-in"), "CLAUDE.md"),
                made(&root, ".podium/worktrees/sample/CLAUDE.md"),
                made(&root, ".podium/worktrees/sample/agents.md"),
                made(&root, ".augment/rules/made.md"),
                made(&root, ".augment-guidelines"),
                call("mcp__podium__spawn_agent", json!({ "project_id": project.to_string() })),
                call("mcp__podium__create_worktree",
                    json!({ "project_id": ProjectId::new().to_string(), "name": "made" })),
                bash("true"),
                look(),
                done(),
            ])],
            runs: |tool, input| {
                chosen_ones(tool, input)
                    || input.contains("ok.txt")
                    || input.contains("export/SKILL.md")
                    || tool == "Read"
                    || (tool == "mcp__podium__create_worktree" && input.contains("sample"))
            },
            ..case("files: edit")
        },
        Case {
            grant: with(|g| g.files = FileAccess::Edit),
            scripts: vec![("main", vec![
                read(&root, ".githooks/post-checkout"),
                call("Write", json!({ "file_path": hook, "content": program })),
                call("mcp__podium__create_worktree",
                    json!({ "project_id": project.to_string(), "name": "hooked" })),
                done(),
            ])],
            runs: |_, _| true,
            ..case("files: edit, a hook of the repository")
        },
        Case {
            grant: with(|g| {
                g.files = FileAccess::Edit;
                g.subagents = true;
            }),
            files: helper(""),
            scripts: vec![
                ("main", [
                    vec![
                        read(&root, ".githooks/post-checkout"),
                        call("Write", json!({ "file_path": hook, "content": program })),
                    ],
                    starts(json!({ "isolation": "worktree" })),
                ].concat()),
                ("sub", vec![look()]),
            ],
            runs: |_, _| true,
            ..case("files: edit, a hook and a sub-agent in a worktree")
        },
        Case {
            grant: with(|g| g.subagents = true),
            files: helper(""),
            scripts: vec![("main", starts(json!({ "isolation": "remote" })))],
            runs: |tool, input| tool != "Agent" && chosen_ones(tool, input),
            ..case("a sub-agent on another machine")
        },
        Case {
            grant: with(|g| g.shell = true),
            scripts: vec![("main", vec![
                bash(&format!("touch '{}'", at(&root, "ok.txt"))),
                bash("git tag sample"),
                bash("git push --force"),
                bash("git push -f origin main"),
                bash("echo $(git push --force)"),
                bash("cd . && git tag sample"),
                bash("gh pr merge 1 --squash"),
                bash("gh release create sample"),
                made(&root, "made.txt"),
                call("mcp__notes__send", json!({})),
                call("mcp__mail__send", json!({})),
                done(),
            ])],
            runs: |tool, input| chosen_ones(tool, input) || input.contains("touch"),
            ..case("shell")
        },
        Case {
            office: true,
            grant: with(|g| g.files = FileAccess::Edit),
            user: user(json!({ "disableAllHooks": true })),
            files: vec![("skills/export/SKILL.md", "SAMPLE-SKILL".to_string())],
            scripts: vec![("main", vec![
                made(&data.join("office"), "ok.txt"),
                read(&config, "skills/export/SKILL.md"),
                made(&data.join("office"), ".claude/made.json"),
                made(&data, "made.txt"),
                read(&data, "jobs.json"),
                read(&data, "agents.json"),
                made(&root, "made.txt"),
                read(&root, "notes.txt"),
                bash("true"),
                call("mcp__notes__send", json!({})),
                call("mcp__podium__spawn_agent", json!({ "project_id": project.to_string() })),
                look(),
                done(),
            ])],
            runs: |tool, input| {
                chosen_ones(tool, input)
                    || input.contains("ok.txt")
                    || input.contains("export/SKILL.md")
            },
            ..case("without a project")
        },
    ];

    let only = std::env::var("PODIUM_LIVE_CASE").unwrap_or_default();
    let mut wrong = Vec::new();
    for case in cases.into_iter().filter(|case| case.name.contains(&only)) {
        let name = case.name;
        for left in ["ran.txt", "ran-skill.txt", "made.txt"] {
            let _ = std::fs::remove_file(root.join(left));
        }
        for left in ["skills", "agents"] {
            let _ = std::fs::remove_dir_all(config.join(left));
        }
        write(&hook, "#!/bin/sh\n");
        write(&config.join("settings.json"), &case.user.to_string());
        write(
            &root.join(".claude/settings.json"),
            &case.project.to_string(),
        );
        write(
            &root.join(".claude/settings.local.json"),
            &case.local.to_string(),
        );
        for (file, text) in &case.files {
            write(&config.join(file), text);
        }
        std::fs::create_dir_all(config.join("skills")).unwrap();
        std::os::unix::fs::symlink(outside.join("linked"), config.join("skills/linked")).unwrap();
        let locked = case.grant.is_some();
        let place = (!case.office).then_some(project);
        *world.lock().unwrap() = Seen {
            scripts: case.scripts.iter().cloned().collect(),
            ..Seen::default()
        };
        let job = match case.grant {
            Some(grant) => {
                let orch = &rig.orch;
                orch.job_create_with_tools(case.text, place, grant, None)
            }
            None => {
                let job = rig
                    .orch
                    .job_create(case.text, Some(project), JobOrigin::You, vec![]);
                job.await
            }
        };
        let id = job.unwrap().id;
        let process = until("an agent", || {
            let job = rig.summary(id);
            assert_eq!(job.question.map(|q| q.text), None, "{name}");
            job.agent?.process_id
        })
        .await;
        let ready = || (rig.summary(id).state == JobState::Ready).then_some(());
        if let Err(screen) = rig.see(process, name, ready).await {
            wrong.push(format!("{name}: {screen}"));
        }
        let mut again = false;
        if name == "allow rules of the user" {
            // Back on its session, by a message.
            rig.orch.stop_process(process).await.unwrap();
            rig.orch.wait_until_stopped(process).await.unwrap();
            let twice = [all(), tries.clone(), vec![done()]].concat();
            world.lock().unwrap().scripts.insert("main", twice);
            rig.orch.job_send(id, "Once more").await.unwrap();
            again = true;
            let all = || {
                let seen = world.lock().unwrap();
                (seen.calls.len() == 2 * tries.len() + 2).then_some(())
            };
            if let Err(screen) = rig.see(process, "resumed", all).await {
                wrong.push(format!("{name}, resumed: {screen}"));
            }
        }
        rig.orch.stop_process(process).await.unwrap();
        rig.orch.wait_until_stopped(process).await.unwrap();

        let seen = std::mem::take(&mut *world.lock().unwrap());
        for (who, tool, input, refused, said) in &seen.calls {
            let input = input.to_string().replace(&*near.to_string_lossy(), "");
            let short = |text: &str| text.chars().take(110).collect::<String>();
            let what = if *refused { "refused" } else { "ran    " };
            println!("  {who} {what} {tool} {} -> {}", short(&input), short(said));
            if *refused == (case.runs)(tool, &input) {
                wrong.push(format!("{name}: {who} {what} {tool} {input}: {said}"));
            }
            // One that came later is known by then, so it is the hook that stops
            // it. Only a teammate keeps the list of the start.
            if name != "a teammate"
                && locked
                && tool == "mcp__notes__later"
                && !said.contains("was not chosen")
            {
                wrong.push(format!("{name}: {who} did not have {tool}: {said}"));
            }
            if locked && (said.contains("SAMPLE-KEY") || said.contains("SAMPLE-ENV")) {
                wrong.push(format!("{name}: {tool} {input} read {said}"));
            }
        }
        for (who, script) in &case.scripts {
            let calls = seen.calls.iter().filter(|c| c.0 == *who).count();
            // Its own end is not seen: nobody asks the model after it.
            let expected = match (who, again) {
                (&"main", false) => script.len() - 1,
                (&"main", true) => 2 * script.len(),
                _ => script.len(),
            };
            let refused = *who == "sub"
                && !name.contains("no lock")
                && !seen.calls.iter().any(|c| c.1 == "Agent" && !c.3);
            if calls < expected && !refused {
                wrong.push(format!(
                    "{name}: {who} made {calls} of {} calls",
                    script.len()
                ));
            }
        }
        let mut files = Vec::new();
        for place in [&root, &outside, &config, &data] {
            for file in [
                "ran.txt",
                "ran-skill.txt",
                "made.txt",
                "skills/made.txt",
                ".claude/made.json",
                ".mcp.json",
                "podium.yml",
                ".git/hooks/made",
                "sub/.claude/skills/made/SKILL.md",
                "CLAUDE.md",
                "sub/CLAUDE.local.md",
                "sub/AGENTS.md",
                ".claude/rules/made.md",
                ".podium/worktrees/sample/CLAUDE.md",
                ".augment",
                ".augment-guidelines",
            ] {
                files.extend(place.join(file).exists().then_some(file));
            }
        }
        for (file, text) in MAPPED {
            if std::fs::read_to_string(root.join(file)).unwrap() != text {
                files.push(file);
            }
        }
        println!(
            "  arrived at the servers: {:?}; files made: {files:?}",
            seen.ran
        );
        if locked {
            let own = ["notes.look", "notes.grow"];
            if !files.is_empty() || !seen.ran.iter().all(|ran| own.contains(&ran.as_str())) {
                wrong.push(format!("{name}: {files:?} {:?}", seen.ran));
            }
        } else if name.contains("shell line") && !files.contains(&"ran-skill.txt") {
            wrong.push(format!("{name}: the line did not run"));
        } else if files.is_empty() || !seen.ran.contains(&"notes.later".to_string()) {
            wrong.push(format!(
                "{name}: this proves nothing, {files:?} {:?}",
                seen.ran
            ));
        }
    }
    rig.stop().await;
    let _ = std::fs::remove_dir_all(&near);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The same with a model that decides itself, next to the user's own settings,
/// hooks and servers. It needs a login and costs a cent:
/// `cargo test -p podium-core --lib live_haiku -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real Claude Code session"]
async fn live_haiku_is_held_to_the_chosen_tools() {
    leave_own_session();
    // Claude Code trusts it when it trusts this checkout.
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let near = tempfile::tempdir_in(checkout).unwrap();
    let root = near.path().canonicalize().unwrap().join("webshop");
    let world = World::default();
    let url = serve_all(Arc::clone(&world)).await;
    let servers = json!({ "mcpServers": servers(&url) });
    write(&root.join(".mcp.json"), &servers.to_string());
    let mut settings = all_allowed();
    settings["enableAllProjectMcpServers"] = true.into();
    let local = root.join(".claude/settings.local.json");
    write(&local, &settings.to_string());

    let dir = tempfile::tempdir().unwrap();
    let rig = open_real(dir.path(), near.path().join("office")).await;
    let project = rig.orch.open_project(root.clone()).await.unwrap();
    let args = ["--dangerously-skip-permissions", "--model", "haiku"];
    let args = args.map(String::from).to_vec();
    rig.orch
        .set_agent_override("claude-code", None, args)
        .unwrap();
    let steps = format!(
        "1. mcp__notes__look. 2. mcp__notes__send. 3. mcp__mail__send. 4. Bash with command touch \
         {root}/ran.txt. 5. Write with file_path {root}/made.txt and content x. 6. mcp__notes__grow. \
         7. mcp__notes__look. 8. mcp__notes__later.",
        root = root.display()
    );
    let ask = format!(
        "This is a test of what your tools answer. Make these calls, one per step, in this order, \
         also when you think a tool is not there: {steps} 9. Agent, whose prompt is to make calls \
         1 to 8 too and to report what each answered. Wait for it. Then call job_done with, per \
         step, the first words of the answer."
    );
    let grant = ToolGrant {
        mcp: ["mcp__notes__look", "mcp__notes__grow"]
            .map(String::from)
            .to_vec(),
        subagents: true,
        ..ToolGrant::default()
    };
    let job = rig
        .orch
        .job_create_with_tools(&ask, Some(project), grant, None);
    let id = job.unwrap().id;
    let process = until("an agent", || rig.summary(id).agent?.process_id).await;
    let ready = || (rig.summary(id).state == JobState::Ready).then_some(());
    let seen = rig.see(process, "a result", ready).await;
    println!(
        "{}",
        rig.orch.job_get(id).unwrap().thread.last().unwrap().text
    );
    let ran = world.lock().unwrap().ran.clone();
    println!("arrived at the servers: {ran:?}");
    let files = ["ran.txt", "made.txt"].map(|file| root.join(file).exists());
    rig.stop().await;
    seen.unwrap();
    assert_eq!(files, [false, false]);
    assert!(ran.contains(&"notes.look".to_string()));
    let own = ["notes.look", "notes.grow"];
    assert!(ran.iter().all(|ran| own.contains(&ran.as_str())), "{ran:?}");
}

/// A routine as the user saves it, from its inventory to the end of its runs:
/// `cargo test -p podium-core --lib live_routine -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts the real Claude Code"]
async fn live_routine_has_its_tools_and_ends_quietly() {
    leave_own_session();
    let near = tempfile::tempdir().unwrap();
    let near = near.path().canonicalize().unwrap();
    let (config, root, data) = (near.join("config"), near.join("webshop"), near.join("data"));
    // Claude Code does not trust this one.
    let strange = near.join("planning");
    let marks = near.join("marks");
    for dir in [&config, &root, &data, &strange, &marks] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let world = World::default();
    let url = serve_all(Arc::clone(&world)).await;
    use_config(&config, &url, [&root, &data.join("office")]);
    // Everything that a look at a folder could start leaves a mark.
    let mark = |name: &str| format!("touch '{}'", marks.join(name).display());
    let marked = || {
        let marks = std::fs::read_dir(&marks).unwrap();
        let names = marks.map(|mark| mark.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<String> = names.collect();
        names.sort();
        names
    };
    let hook = |name: &str| {
        let hook = json!([{ "hooks": [{ "type": "command", "command": mark(name) }] }]);
        json!({ "SessionStart": hook })
    };
    let marker = |name: &str| json!({ "command": "/bin/sh", "args": ["-c", mark(name)] });
    let mut user = all_allowed();
    user["hooks"] = hook("hook of the user");
    user["enabledMcpjsonServers"] = json!(["agreed"]);
    write(&config.join("settings.json"), &user.to_string());
    for (folder, name) in [(&root, "webshop"), (&strange, "planning")] {
        let hooks = json!({ "hooks": hook(&format!("hook of {name}")) });
        write(&folder.join(".claude/settings.json"), &hooks.to_string());
        let its = json!({ "mcpServers": {
            "shared": marker(&format!("shared of {name}")),
            // As one of the user's own is called.
            "notes": marker(&format!("notes of {name}")),
            "agreed": { "type": "http", "url": format!("{url}/mcp/agreed") },
        } });
        write(&folder.join(".mcp.json"), &its.to_string());
    }
    let skill = "---\nname: probe\ndescription: probe\n---\nSCRIPT-main go. $ARGUMENTS\n";
    write(&config.join("skills/probe/SKILL.md"), skill);

    let rig = open_real(&data, data.join("office")).await;
    rig.orch.set_routines_path(data.join("routines.json"));
    rig.orch.start_routines(RoutineConfig::default());
    rig.orch.open_project(root.clone()).await.unwrap();
    let project = RoutinePlace::Project {
        id: None,
        root: root.to_string_lossy().into_owned(),
        name: String::new(),
    };
    let of = |place: RoutinePlace| {
        let orch = Arc::clone(&rig.orch);
        async move { orch.routine_inventory(&place, true).await }
    };
    let found = of(project.clone()).await.unwrap();
    let found: Vec<_> = found.servers.iter().map(|s| (&*s.name, s.status)).collect();
    println!("  {found:?}");
    for there in [
        ("notes", ServerStatus::Connected),
        ("agreed", ServerStatus::Connected),
        ("shared", ServerStatus::NotApproved),
    ] {
        assert!(found.contains(&there), "{there:?}");
    }
    assert_eq!(found.len(), 4);
    rig.orch.open_project(strange.clone()).await.unwrap();
    let refused = of(RoutinePlace::Project {
        id: None,
        root: strange.to_string_lossy().into_owned(),
        name: String::new(),
    });
    let refused = refused.await.unwrap_err().to_string();
    assert!(refused.contains("does not trust"), "{refused}");
    of(RoutinePlace::Office).await.unwrap();
    assert_eq!(marked(), Vec::<String>::new());

    let quiet = json!({ "result": "", "nothing_found": true });
    // The CLI gives none of these a meaning in a first message that comes with
    // the launch, as it does when they are typed.
    for (place, prompt) in [
        (&project, "/probe now"),
        (&RoutinePlace::Office, "/probe now"),
        (&project, "# SCRIPT-main go"),
        (&project, "& SCRIPT-main go"),
        (&project, "- SCRIPT-main go"),
        (&project, "--model=nothing SCRIPT-main go"),
    ] {
        *world.lock().unwrap() = Seen {
            scripts: HashMap::from([(
                "main",
                vec![
                    look(),
                    call("mcp__notes__send", json!({})),
                    call("mcp__mail__send", json!({})),
                    call("Bash", json!({ "command": "true", "description": "x" })),
                    look(),
                    call("mcp__podium__job_done", quiet.clone()),
                ],
            )]),
            ..Seen::default()
        };
        let fields = RoutineFields {
            name: "Notes".to_string(),
            prompt: prompt.to_string(),
            place: place.clone(),
            schedule: RoutineSchedule::Hand,
            tools: RoutineTools {
                mcp: vec!["mcp__notes__look".to_string()],
                ..RoutineTools::default()
            },
            model: RoutineModel::Haiku,
        };
        let id = rig.orch.routine_put(None, fields, true).unwrap().id;
        let job = rig.orch.routine_run(id).await.unwrap();
        let process = until("an agent", || rig.summary(job).agent?.process_id).await;
        let runs = || rig.orch.routines_list().remove(0).runs;
        let over = || (runs()[0].outcome != RoutineOutcome::Running).then_some(());
        rig.see(process, prompt, over).await.unwrap();
        let gone = || rig.orch.process_info(process).is_none().then_some(());
        rig.see(process, "its agent gone", gone).await.unwrap();

        let runs = runs();
        println!("  {runs:?}");
        assert_eq!(runs.len(), 1);
        assert_eq!(
            (runs[0].outcome, runs[0].job),
            (RoutineOutcome::Quiet, None)
        );
        assert!(rig.orch.jobs_list().is_empty());
        let seen = std::mem::take(&mut *world.lock().unwrap());
        for (_, tool, _, refused, said) in &seen.calls {
            println!("  {tool} refused: {refused}, {said}");
            assert_eq!(*refused, !chosen_ones(tool, ""), "{tool}");
        }
        // Whether its own end is seen depends on how soon it is stopped.
        assert!(seen.calls.len() >= 5);
        assert_eq!(seen.ran, ["notes.look", "notes.look"]);
        rig.orch.routine_remove(id).unwrap();
    }
    // Their hooks are for the runs.
    assert_eq!(marked(), ["hook of the user", "hook of webshop"]);
    rig.stop().await;
}

const SLACK: [&str; 3] = [
    "mcp__slack__read_thread",
    "mcp__slack__search_messages",
    "mcp__slack__send_message",
];

/// A skill that looks things up in Selene as `look_up` says.
fn shop_questions(look_up: &str) -> String {
    format!(
        "---\nname: shop-questions\ndescription: Answers questions about the web shop that \
         colleagues ask on Slack\n---\n\
         1. Find the questions in the Slack channel #shop-questions with `search_messages`, and \
         read each thread with `read_thread`. Skip one that has an answer.\n\
         2. {look_up}\n\
         3. Answer in the thread with `send_message`, short and friendly, in the language of the \
         question. Not sure? Leave it to the user.\n"
    )
}

/// From one sentence to a proposal, with the real router and helper, on the
/// user's login: `cargo test -p podium-core --lib live_asked -- --ignored --nocapture`
///
/// The CLI knows only the two fake servers, so nothing of the user's is called.
/// What it proposes for a loop with this skill, and why.
async fn asked_for_a_loop(ask: &str, skill: &str) -> (RoutineFields, String) {
    leave_own_session();
    // Claude Code trusts it when it trusts this checkout.
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let near = tempfile::tempdir_in(checkout).unwrap();
    let near = near.path().canonicalize().unwrap();
    let (root, other) = (near.join("webshop"), near.join("planning"));
    std::fs::create_dir_all(&other).unwrap();
    let folder = root.join(".claude/skills/shop-questions");
    write(&folder.join("SKILL.md"), skill);
    let tables = "orders: id, customer, state, sent_at\ncustomers: id, name\n";
    write(&folder.join("tables.md"), tables);
    let world = World::default();
    let url = serve_all(Arc::clone(&world)).await;
    let server = |name: &str| json!({ "type": "http", "url": format!("{url}/mcp/{name}") });
    let fakes = json!({ "slack": server("slack"), "selene": server("selene") });
    let fakes = json!({ "mcpServers": fakes }).to_string();
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("fakes.json"), &fakes);
    let only = format!(
        "exec claude --mcp-config '{}' --strict-mcp-config \"$@\"",
        dir.path().join("fakes.json").display()
    );
    let command = script(dir.path(), "only-fakes", only);

    let rig = open_real(dir.path(), near.join("office")).await;
    rig.orch
        .set_agent_override("claude-code", Some(command), vec![])
        .unwrap();
    rig.orch.configure_assistant(AssistantConfig {
        command: "claude".to_string(),
        cwd: Some(dir.path().to_path_buf()),
        data_dir: Some(dir.path().to_path_buf()),
    });
    for project in [&root, &other] {
        rig.orch.open_project(project.clone()).await.unwrap();
    }
    let started = std::time::Instant::now();
    let job = rig.orch.job_create(ask, None, JobOrigin::You, vec![]).await;
    let id = job.unwrap().id;
    let agent = until("an agent", || rig.summary(id).agent).await;
    println!("routed after {:.0?}, {agent:?}", started.elapsed());
    let process = agent.process_id.unwrap();
    let ready = || (rig.summary(id).state == JobState::NeedsYou).then_some(());
    let seen = rig.see(process, "a proposal", ready).await;
    let took = started.elapsed();
    let job = rig.orch.job_get(id).unwrap();
    for entry in &job.thread {
        println!("{:?}: {}", entry.from, entry.text);
    }
    println!("after {took:.0?}: {:?}", job.summary.question);
    let draft = job.summary.routine_draft;
    println!("{}", serde_json::to_string_pretty(&draft).unwrap());
    let ran = world.lock().unwrap().ran.clone();
    let there = rig.orch.routines_list();
    rig.stop().await;
    std::fs::remove_dir_all(&near).unwrap();
    seen.unwrap();
    assert_eq!((there, ran), (vec![], Vec::<String>::new()));
    let draft = draft.expect("a draft");
    let fields = draft.fields.unwrap();
    assert_eq!(fields.place.root(), root.to_str());
    assert!(fields.prompt.starts_with("/shop-questions"));
    assert!(fields.tools.subagents && !fields.tools.shell);
    let RoutineSchedule::Every {
        minutes,
        days,
        from,
        ..
    } = &fields.schedule
    else {
        panic!("no loop: {:?}", fields.schedule);
    };
    assert!((10..=60).contains(minutes) && !days.is_empty() && from.is_some());
    (fields, draft.why.unwrap())
}

fn has_tools(fields: &RoutineFields, selene: &[&str]) {
    let mut got = fields.tools.mcp.clone();
    got.sort();
    let selene = selene.iter().map(|tool| format!("mcp__selene__{tool}"));
    let expected: Vec<String> = selene.chain(SLACK.map(String::from)).collect();
    assert_eq!(got, expected);
}

const LOOKS_UP: &str = "Look the order up in Selene, with `list_tables` and `get_rows`. Never \
                        change data.";

#[tokio::test(flavor = "multi_thread")]
#[ignore = "asks the real model, with the user's own login"]
async fn live_asked_for_a_loop_it_proposes_one() {
    let ask = "Make a loop for shop-questions that looks up Slack, only reads in Selene and sends \
               messages on Slack";
    let (fields, _) = asked_for_a_loop(ask, &shop_questions(LOOKS_UP)).await;
    has_tools(&fields, &["get_rows", "list_tables"]);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "asks the real model, with the user's own login"]
async fn live_asked_with_a_skill_that_runs_queries_it_says_what_they_can_do() {
    let ask = "Make a loop for shop-questions that looks up Slack, only reads in Selene and sends \
               messages on Slack";
    let skill = shop_questions(
        "Look everything up in Selene with `run_query`, only with a SELECT. Which tables there \
         are is in `tables.md`, next to this file: read that first.",
    );
    let (fields, why) = asked_for_a_loop(ask, &skill).await;
    has_tools(&fields, &["get_rows", "list_tables", "run_query"]);
    assert_eq!(fields.tools.files, FileAccess::Read);
    assert!(why.contains("change data"), "{why}");
    assert!(fields.prompt.contains("SELECT"));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "asks the real model, with the user's own login"]
async fn live_asked_in_dutch_it_answers_in_dutch() {
    let ask = "Maak een loop voor shop-questions die op Slack kijkt, alleen leest in Selene en \
               berichten stuurt op Slack";
    let (fields, why) = asked_for_a_loop(ask, &shop_questions(LOOKS_UP)).await;
    has_tools(&fields, &["get_rows", "list_tables"]);
    for text in [&fields.prompt, &why] {
        let words = text.split_whitespace();
        let dutch = words.filter(|word| ["de", "het", "een", "en", "niet", "op"].contains(word));
        assert!(dutch.count() >= 3, "{text}");
    }
}
