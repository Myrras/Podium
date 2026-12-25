//! Which MCP servers, tools and skills the user's Claude Code has in a place:
//! what a routine can be given.
//!
//! One headless run of the CLI in that folder, started like an agent there,
//! asked over its control channel (`initialize`, `mcp_status`): no prompt, so
//! no model call, and no tool is called.
//!
//! What it answers holds secrets (a server's `config` has headers and tokens,
//! its `error` may have a URL with one, and there is the user's account). Only
//! the typed fields below are taken from it, nothing here logs, and every error
//! is Podium's own text.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Split};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::OnceCell;
use tokio::time::{sleep, timeout, timeout_at, Instant};

use crate::gate;
use crate::jobs::{one_line, visible};

/// How long an answer is kept per place.
const KEEP: Duration = Duration::from_secs(60);
/// For all the asking together.
const LIMIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(250);
/// WSL only: how long the CLI gets to stop by itself before `wsl.exe` is
/// killed, as the routine check gives it.
const WSL_GRACE: Duration = Duration::from_secs(5);
const MAX_DESCRIPTION_CHARS: usize = 500;

const FAIL_START: &str = "the claude CLI could not be started";
const FAIL_MISSING: &str = "the claude CLI was not found";
const FAIL_ENDED: &str =
    "the claude CLI stopped without an answer; check that it is installed and \
                          up to date";
const FAIL_OLD: &str = "this claude CLI cannot list its servers and tools; update Claude Code";
const FAIL_SIGNED_OUT: &str = "the claude CLI is not signed in; run claude and use /login";
const FAIL_TIMEOUT: &str = "the claude CLI took too long to answer";
const FAIL_UNREADABLE: &str = "the claude CLI answered in a way Podium does not understand";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Inventory {
    pub cli_version: String,
    /// Without Podium's own: a job gets its tools by itself.
    pub servers: Vec<InventoryServer>,
    pub skills: Vec<InventorySkill>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InventoryServer {
    /// As the CLI has it: `claude.ai Slack`.
    pub name: String,
    pub status: ServerStatus,
    /// None unless it is connected.
    pub tools: Vec<InventoryTool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ServerStatus {
    Connected,
    /// Still connecting when the time was up.
    Pending,
    Failed,
    NeedsAuth,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InventoryTool {
    /// Exactly as the CLI calls it: `mcp__claude_ai_Slack__slack_read_thread`.
    pub name: String,
    pub label: String,
    /// It only reads. `false`: it can change or send, or does not say.
    pub reads: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InventorySkill {
    pub name: String,
    pub description: String,
}

type Kept = Arc<OnceCell<(Instant, Inventory)>>;

/// Asks the CLI, and keeps each place's answer for a short while.
pub struct Inventories {
    command: String,
    limit: Duration,
    places: Mutex<HashMap<PathBuf, Kept>>,
}

impl Inventories {
    /// `command` is the `claude` that agents are started with.
    pub fn new(command: impl Into<String>) -> Self {
        Self {
            command: command.into(),
            limit: LIMIT,
            places: Mutex::default(),
        }
    }

    /// What `place`, a folder that exists, has. `fresh` skips an answer kept
    /// from before. One run per place at a time: who asks meanwhile gets the
    /// same answer. An error is Podium's own text.
    ///
    /// The CLI runs the folder's hooks and project servers here without asking
    /// whether the folder is trusted, so only ask for a place an agent of the
    /// user's would start in (the office folder scrubbed first).
    pub async fn of(&self, place: &Path, fresh: bool) -> Result<Inventory, &'static str> {
        let kept = {
            let mut places = self.places.lock().expect("inventory lock");
            let kept = places.entry(place.to_path_buf()).or_default();
            if kept
                .get()
                .is_some_and(|(at, _)| fresh || at.elapsed() >= KEEP)
            {
                *kept = Kept::default();
            }
            kept.clone()
        };
        let ask = || async {
            let inventory = run(&self.command, place, self.limit).await?;
            Ok::<_, &'static str>((Instant::now(), inventory))
        };
        Ok(kept.get_or_try_init(ask).await?.1.clone())
    }
}

/// The CLI and every server it started: killed when this goes, also when the
/// asking is dropped half way.
// shortcut: on Windows a server that outlives a CLI which ended by itself is
// not found again; a Job Object would, if that turns out to happen.
struct Tree(u32);

impl Drop for Tree {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use nix::sys::signal::{killpg, Signal};
            let _ = killpg(nix::unistd::Pid::from_raw(self.0 as i32), Signal::SIGKILL);
        }
        #[cfg(windows)]
        {
            let mut cmd = std::process::Command::new("taskkill");
            cmd.args(["/T", "/F", "/PID", &self.0.to_string()])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            crate::platform::hide_console_window(&mut cmd);
            let _ = cmd.status();
        }
    }
}

// shortcut: in WSL mode this runs in the distro, also for a Windows-drive
// project whose agents run natively (`nativeDriveProjects`), like the routine
// check; needs a `cli_command` per backend.
async fn run(command: &str, place: &Path, limit: Duration) -> Result<Inventory, &'static str> {
    let command = crate::platform::quote_arg(command).map_err(|_| FAIL_START)?;
    let line = format!(
        "{command} -p --input-format stream-json --output-format stream-json --verbose \
         --no-session-persistence"
    );
    let cli = crate::platform::cli_command(Some(place), &line).map_err(|_| FAIL_START)?;
    #[cfg(unix)]
    let cli = in_own_group(cli);
    let mut command = crate::router::prepare(Some(place), cli);
    let mut child = crate::platform::spawn_gated(|| command.spawn()).map_err(|_| FAIL_START)?;
    // Declared after `child`, so dropped before it: the tree is found by its
    // living parent on Windows.
    let tree = child.id().map(Tree);
    let mut cli = Cli {
        stdin: child.stdin.take().expect("stdin piped"),
        out: BufReader::new(child.stdout.take().expect("stdout piped")).split(b'\n'),
        asked: 0,
    };
    let mut answer = inventory(&mut cli, limit).await;
    drop(cli);
    if answer == Err(FAIL_ENDED) {
        let status = timeout(Duration::from_secs(1), child.wait()).await;
        if matches!(status, Ok(Ok(status)) if status.code() == Some(127)) {
            answer = Err(FAIL_MISSING);
        }
    } else if crate::platform::wsl().is_some() {
        let _ = timeout(WSL_GRACE, child.wait()).await;
    }
    drop(tree);
    let _ = child.kill().await;
    answer
}

/// `shell`, a login shell with its command, in a process group of its own: its
/// servers are in there too, so one signal ends them all. Job control has to be
/// off then: an interactive zsh that is not in front stops itself when Podium
/// runs from a terminal.
#[cfg(unix)]
fn in_own_group(shell: std::process::Command) -> std::process::Command {
    use std::os::unix::process::CommandExt;

    let program = shell.get_program();
    let mut command = std::process::Command::new(program);
    let name = Path::new(program)
        .file_name()
        .and_then(|name| name.to_str());
    // Not every shell knows the flag.
    if matches!(name, Some("zsh" | "bash" | "sh" | "dash" | "ksh")) {
        command.arg("+m");
    }
    command.args(shell.get_args()).process_group(0);
    command
}

struct Cli {
    stdin: ChildStdin,
    out: Split<BufReader<ChildStdout>>,
    asked: u32,
}

impl Cli {
    /// One control request and its answer. Every other line is passed over:
    /// hook events, a chatty shell profile.
    async fn ask<T: DeserializeOwned>(&mut self, subtype: &str) -> Result<T, &'static str> {
        self.asked += 1;
        let id = self.asked.to_string();
        let request = json!({
            "type": "control_request",
            "request_id": id,
            "request": { "subtype": subtype },
        });
        let line = format!("{request}\n");
        let sent = self.stdin.write_all(line.as_bytes()).await;
        sent.map_err(|_| FAIL_ENDED)?;
        while let Ok(Some(line)) = self.out.next_segment().await {
            let Ok(mut line) = serde_json::from_slice::<Value>(&line) else {
                continue;
            };
            if line["type"] != "control_response" || line["response"]["request_id"] != id.as_str() {
                continue;
            }
            if line["response"]["subtype"] != "success" {
                return Err(FAIL_OLD);
            }
            // Serde's own message can quote what it could not read.
            return T::deserialize(line["response"]["response"].take())
                .map_err(|_| FAIL_UNREADABLE);
        }
        Err(FAIL_ENDED)
    }
}

/// What is taken from the answer to `initialize`.
#[derive(Deserialize)]
struct Hello {
    claude_code_version: Option<String>,
    #[serde(default)]
    account: Account,
    #[serde(default)]
    commands: Vec<Command>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Account {
    token_source: Option<String>,
    api_key_source: Option<String>,
    api_provider: Option<String>,
}

impl Account {
    fn signed_out(&self) -> bool {
        self.token_source.as_deref() == Some("none")
            && matches!(self.api_key_source.as_deref(), None | Some("none"))
            // Bedrock and the like sign in elsewhere.
            && self.api_provider.as_deref() == Some("firstParty")
    }
}

#[derive(Deserialize)]
struct Command {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    builtin: Option<bool>,
}

/// What is taken from the answer to `mcp_status`.
#[derive(Deserialize)]
struct Servers {
    #[serde(rename = "mcpServers")]
    servers: Vec<Server>,
}

#[derive(Deserialize)]
struct Server {
    name: String,
    status: String,
    #[serde(default)]
    tools: Vec<Tool>,
}

#[derive(Deserialize)]
struct Tool {
    name: String,
    #[serde(default)]
    annotations: Marks,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Marks {
    read_only: bool,
    destructive: bool,
}

async fn inventory(cli: &mut Cli, limit: Duration) -> Result<Inventory, &'static str> {
    let deadline = Instant::now() + limit;
    let hello = timeout_at(deadline, cli.ask::<Hello>("initialize")).await;
    let hello = hello.map_err(|_| FAIL_TIMEOUT)??;
    if hello.account.signed_out() {
        return Err(FAIL_SIGNED_OUT);
    }
    let cli_version = hello.claude_code_version.ok_or(FAIL_OLD)?;
    let status = timeout_at(deadline, cli.ask::<Servers>("mcp_status")).await;
    let mut servers = status.map_err(|_| FAIL_TIMEOUT)??.servers;
    while servers.iter().any(|server| server.status == "pending")
        && Instant::now() + POLL < deadline
    {
        sleep(POLL).await;
        match timeout_at(deadline, cli.ask::<Servers>("mcp_status")).await {
            Ok(Ok(later)) => servers = later.servers,
            // What it said last still holds.
            _ => break,
        }
    }
    let skills = hello.commands.into_iter();
    Ok(Inventory {
        cli_version,
        servers: servers
            .into_iter()
            .filter(|server| server.name != crate::mcp::install::SERVER_NAME)
            .map(server)
            .collect(),
        skills: skills
            .filter(|command| command.builtin != Some(true))
            .map(|command| InventorySkill {
                name: command.name,
                description: one_line(&visible(&command.description), MAX_DESCRIPTION_CHARS),
            })
            .collect(),
    })
}

fn server(server: Server) -> InventoryServer {
    let status = match server.status.as_str() {
        "connected" => ServerStatus::Connected,
        "pending" => ServerStatus::Pending,
        "needs-auth" => ServerStatus::NeedsAuth,
        "disabled" => ServerStatus::Disabled,
        _ => ServerStatus::Failed,
    };
    let prefix = server_part(&server.name);
    let tools = match status {
        ServerStatus::Connected => server.tools,
        _ => Vec::new(),
    };
    let tool = |tool: Tool| {
        let label = plain(&tool.name);
        InventoryTool {
            name: format!("mcp__{prefix}__{label}"),
            reads: reads(&tool.name, &tool.annotations),
            label,
        }
    };
    InventoryServer {
        name: server.name,
        status,
        tools: tools.into_iter().map(tool).collect(),
    }
}

/// `name` with what the CLI does not take in a tool's name replaced.
fn plain(name: &str) -> String {
    let allowed = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    name.chars()
        .map(|c| if allowed(c) { c } else { '_' })
        .collect()
}

/// The server's part of its tools' names, as Claude Code 2.1.358 makes it.
pub(crate) fn server_part(server: &str) -> String {
    let part = plain(server);
    if !server.starts_with("claude.ai ") {
        return part;
    }
    let words: Vec<&str> = part.split('_').filter(|word| !word.is_empty()).collect();
    words.join("_")
}

impl InventoryTool {
    /// Whether it runs whatever query it is given.
    pub(crate) fn runs_a_query(&self) -> bool {
        runs_a_query(&gate::words(&self.label))
    }
}

fn reads(tool: &str, marks: &Marks) -> bool {
    let words = gate::words(tool);
    !runs_a_query(&words) && (marks.read_only || (!marks.destructive && gate::name_reads(&words)))
}

/// Whether it runs a query or a statement, which can change data however the
/// tool is marked. One that only says it lists or gets them does not.
fn runs_a_query(name: &[String]) -> bool {
    const WHAT: [&str; 5] = ["query", "queries", "sql", "statement", "statements"];
    const LOOKS: [&str; 7] = ["search", "list", "get", "find", "fetch", "view", "lookup"];
    let about = name
        .iter()
        .any(|word| WHAT.iter().any(|what| word.ends_with(what)));
    about && (gate::any(name, &["run", "execute", "exec"]) || !gate::any(name, &LOOKS))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_reads() {
        let unmarked = Marks::default();
        let marked = Marks {
            read_only: true,
            destructive: false,
        };
        let destructive = Marks {
            read_only: false,
            destructive: true,
        };
        for name in [
            "list_connections",
            "get_query_rows",
            "list_results",
            "get_result",
            "get-vraag",
            "get-vraag-bijlage",
            "slack_search_public",
            "slack_read_thread",
            "listQueries",
        ] {
            assert!(reads(name, &unmarked), "{name}");
            assert!(reads(name, &marked), "{name}");
            assert!(!reads(name, &destructive), "{name}");
        }
        for name in [
            "run_query",
            "run-query",
            "runQuery",
            "runquery",
            "execute-statement",
            "execute_sql",
            "executesql",
            "exec_query",
            "read_query",
            "query",
            "sql",
            "query_database",
            "get_and_run_query",
        ] {
            assert!(!reads(name, &unmarked), "{name}");
            assert!(!reads(name, &marked), "{name} marked");
        }
        for name in [
            "send_message",
            "sending",
            "slack_send_message",
            "post_message",
            "posting",
            "reply_to_thread",
            "replying",
            "create_issue",
            "creating",
            "delete_file",
            "deleting",
            "list_and_delete",
            // It does not say.
            "messages",
            "describe_table",
            "",
        ] {
            assert!(!reads(name, &unmarked), "{name}");
        }
        assert!(reads("describe_table", &marked));
    }

    /// As 2.1.358 named the tools of servers called so.
    #[test]
    fn a_tool_is_named_as_the_cli_does() {
        for (server, part) in [
            ("claude.ai My  Fake.", "claude_ai_My_Fake"),
            ("plugin:a:b", "plugin_a_b"),
            ("a__b", "a__b"),
            ("_x_", "_x_"),
        ] {
            assert_eq!(server_part(server), part);
        }
        assert_eq!(plain("do.it now"), "do_it_now");
    }

    /// A project folder of one's own in `PODIUM_LIVE_DIR`. Prints names and
    /// numbers only.
    /// `cargo test -p podium-core --lib live_inventory -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "starts the user's own Claude Code and MCP servers"]
    async fn live_inventory() {
        let dir = std::env::var_os("PODIUM_LIVE_DIR").map(PathBuf::from);
        let dir = dir.unwrap_or_else(|| env!("CARGO_MANIFEST_DIR").into());
        let started = std::time::Instant::now();
        let found = Inventories::new("claude").of(&dir, false).await;
        let found = found.expect("an inventory");
        let took = started.elapsed().as_secs_f32();
        for server in &found.servers {
            let read = server.tools.iter().filter(|tool| tool.reads).count();
            println!(
                "{} {:?}: {} tools, {read} read",
                server.name,
                server.status,
                server.tools.len()
            );
        }
        println!(
            "CLI {}, {} skills, {took:.1}s",
            found.cli_version,
            found.skills.len()
        );
    }

    #[cfg(unix)]
    mod with_a_fake_cli {
        use std::fmt::Write as _;

        use tracing::field::{Field, Visit};
        use tracing::span;

        use super::*;

        #[test]
        fn a_shell_in_its_own_group_leaves_job_control_alone() {
            for (shell, args) in [
                ("/bin/zsh", &["+m", "-lic", "exec x"][..]),
                ("/opt/bin/fish", &["-lic", "exec x"][..]),
            ] {
                let mut command = std::process::Command::new(shell);
                command.args(["-lic", "exec x"]);
                let got: Vec<_> = in_own_group(command)
                    .get_args()
                    .map(|a| a.to_owned())
                    .collect();
                assert_eq!(got, args, "{shell}");
            }
        }

        const HELLO: &str = r#"{"claude_code_version":"9.9.9","account":{"email":"s3cr3t@example.test","tokenSource":"claude.ai","apiProvider":"firstParty"},"commands":[{"name":"tidy-up","description":"Tidy\n the  shop","argumentHint":""},{"name":"compact","description":"x","builtin":true}]}"#;

        fn server(name: &str, status: &str) -> String {
            let tools = match status {
                "connected" => {
                    r#"[{"name":"search_orders","description":"s3cr3t","annotations":{"readOnly":true}},{"name":"send_message","annotations":{}},{"name":"run_query","annotations":{"readOnly":true}}]"#
                }
                _ => "[]",
            };
            format!(
                r#"{{"name":"{name}","status":"{status}","config":{{"headers":{{"Authorization":"Bearer s3cr3t"}},"env":{{"KEY":"s3cr3t"}}}},"error":"no answer from https://x.test/?token=s3cr3t","tools":{tools}}}"#
            )
        }

        fn servers(list: &[String]) -> String {
            format!(r#"{{"mcpServers":[{}]}}"#, list.join(","))
        }

        struct Fake {
            dir: tempfile::TempDir,
            inventories: Inventories,
        }

        impl Fake {
            /// A CLI that does `body`.
            fn new(body: &str) -> Self {
                let dir = tempfile::tempdir().unwrap();
                let script = dir.path().join("fake-claude");
                crate::test_exe::write_exe(&script, &format!("#!/bin/sh\n{body}\n"));
                let inventories = Inventories::new(script.to_string_lossy());
                Self { dir, inventories }
            }

            /// One that answers `initialize` with `hello` and each
            /// `mcp_status` with the next of `status`, the last one for good.
            fn answering(hello: &str, status: &[String]) -> Self {
                let fake = Self::new("");
                let path = |name: &str| fake.dir.path().join(name);
                std::fs::write(path("hello"), hello).unwrap();
                for (at, status) in status.iter().enumerate() {
                    std::fs::write(path(&format!("status{}", at + 1)), status).unwrap();
                }
                let body = r#"#!/bin/sh
cd "$(dirname "$0")"
echo run >> runs
echo 'hello from a shell profile'
echo '{"type":"system","subtype":"hook_started"}'
n=0
while read -r line; do
  id=${line#*'"request_id":"'}; id=${id%%'"'*}
  case $line in
    *initialize*) body=$(cat hello) ;;
    *) n=$((n+1)); [ -f status$n ] && last=status$n; body=$(cat $last) ;;
  esac
  printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":%s}}\n' "$id" "$body"
done"#;
                crate::test_exe::write_exe(&path("fake-claude"), body);
                fake
            }

            async fn ask(&self) -> Result<Inventory, &'static str> {
                self.inventories.of(self.dir.path(), false).await
            }

            fn runs(&self) -> usize {
                let runs = std::fs::read_to_string(self.dir.path().join("runs"));
                runs.unwrap_or_default().lines().count()
            }
        }

        /// Everything logged on this thread.
        #[derive(Clone, Default)]
        struct Log(Arc<Mutex<String>>);

        impl Visit for Log {
            fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
                let _ = writeln!(self.0.lock().unwrap(), "{field}={value:?}");
            }
        }

        impl tracing::Subscriber for Log {
            fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
                true
            }
            fn new_span(&self, span: &span::Attributes<'_>) -> span::Id {
                span.record(&mut self.clone());
                span::Id::from_u64(1)
            }
            fn record(&self, _: &span::Id, values: &span::Record<'_>) {
                values.record(&mut self.clone());
            }
            fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}
            fn event(&self, event: &tracing::Event<'_>) {
                event.record(&mut self.clone());
            }
            fn enter(&self, _: &span::Id) {}
            fn exit(&self, _: &span::Id) {}
        }

        #[tokio::test]
        async fn an_answer_without_its_secrets() {
            let log = Log::default();
            let _logging = tracing::subscriber::set_default(log.clone());
            tracing::debug!("listening");
            let fake = Fake::answering(
                HELLO,
                &[servers(&[
                    server("shop", "connected"),
                    server("claude.ai Slack", "connected"),
                    server("podium", "connected"),
                    server("locked", "needs-auth"),
                    server("off", "disabled"),
                    server("gone", "failed"),
                ])],
            );
            let found = fake.ask().await.unwrap();
            assert_eq!(found.cli_version, "9.9.9");
            assert_eq!(
                found.skills,
                [InventorySkill {
                    name: "tidy-up".into(),
                    description: "Tidy the shop".into(),
                }]
            );
            let names: Vec<_> = found.servers.iter().map(|s| (&*s.name, s.status)).collect();
            assert_eq!(
                names,
                [
                    ("shop", ServerStatus::Connected),
                    ("claude.ai Slack", ServerStatus::Connected),
                    ("locked", ServerStatus::NeedsAuth),
                    ("off", ServerStatus::Disabled),
                    ("gone", ServerStatus::Failed),
                ]
            );
            let tools: Vec<_> = found.servers[1]
                .tools
                .iter()
                .map(|t| (&*t.name, &*t.label, t.reads))
                .collect();
            assert_eq!(
                tools,
                [
                    ("mcp__claude_ai_Slack__search_orders", "search_orders", true),
                    ("mcp__claude_ai_Slack__send_message", "send_message", false),
                    ("mcp__claude_ai_Slack__run_query", "run_query", false),
                ]
            );
            let wire = serde_json::to_string(&found).unwrap();
            assert!(wire.contains(r#""cliVersion":"9.9.9""#), "{wire}");
            assert!(wire.contains(r#""status":"needsAuth""#), "{wire}");
            let log = log.0.lock().unwrap().clone();
            assert!(log.contains("listening"), "{log}");
            for text in [wire, format!("{found:?}"), log] {
                assert!(!text.contains("s3cr3t"), "{text}");
            }
        }

        #[tokio::test]
        async fn an_answer_podium_cannot_read_is_not_quoted() {
            let log = Log::default();
            let _logging = tracing::subscriber::set_default(log.clone());
            let fake = Fake::answering(HELLO, &[r#"{"mcpServers":"s3cr3t"}"#.to_string()]);
            assert_eq!(fake.ask().await, Err(FAIL_UNREADABLE));
            assert!(!log.0.lock().unwrap().contains("s3cr3t"));
        }

        #[tokio::test]
        async fn a_server_that_comes_up_late_is_waited_for() {
            let pending = servers(&[server("shop", "pending")]);
            let up = servers(&[server("shop", "connected")]);
            let fake = Fake::answering(HELLO, &[pending.clone(), pending, up]);
            let found = fake.ask().await.unwrap();
            assert_eq!(found.servers[0].status, ServerStatus::Connected);
            assert_eq!(found.servers[0].tools.len(), 3);
        }

        #[tokio::test]
        async fn a_server_that_never_comes_up_has_no_tools() {
            let list = servers(&[server("shop", "connected"), server("slow", "pending")]);
            let mut fake = Fake::answering(HELLO, &[list]);
            let mut found = Err("");
            // A busy machine can need longer to start it.
            for limit in [4, 15, 60].map(Duration::from_secs) {
                if found.is_err() {
                    fake.inventories.limit = limit;
                    found = fake.ask().await;
                }
            }
            let found = found.unwrap();
            assert_eq!(found.servers[1].status, ServerStatus::Pending);
            assert_eq!(found.servers[1].tools, []);
            assert_eq!(found.servers[0].tools.len(), 3);
        }

        #[tokio::test]
        async fn a_hung_cli_is_killed_with_what_it_started() {
            let mut fake = Fake::new(
                "cd \"$(dirname \"$0\")\"\nsleep 30 &\necho $! > server\necho $$ > cli\nwait",
            );
            for limit in [4, 15, 60].map(Duration::from_secs) {
                fake.inventories.limit = limit;
                assert_eq!(fake.ask().await, Err(FAIL_TIMEOUT));
                if fake.dir.path().join("cli").exists() {
                    break;
                }
            }
            for file in ["cli", "server"] {
                let pid = std::fs::read_to_string(fake.dir.path().join(file)).unwrap();
                gone(pid.trim().parse().unwrap()).await;
            }
        }

        #[tokio::test]
        async fn what_an_answered_cli_started_is_killed_too() {
            let body = "cd \"$(dirname \"$0\")\"\nsleep 30 >/dev/null &\necho $! > server\n\
                        read -r line\necho '{\"type\":\"control_response\",\"response\":\
                        {\"subtype\":\"error\",\"request_id\":\"1\",\"error\":\"s3cr3t\"}}'";
            let fake = Fake::new(body);
            assert_eq!(fake.ask().await, Err(FAIL_OLD));
            let pid = std::fs::read_to_string(fake.dir.path().join("server")).unwrap();
            gone(pid.trim().parse().unwrap()).await;
        }

        async fn gone(pid: i32) {
            let pid = nix::unistd::Pid::from_raw(pid);
            for _ in 0..500 {
                if nix::sys::signal::kill(pid, None).is_err() {
                    return;
                }
                sleep(Duration::from_millis(10)).await;
            }
            panic!("{pid} still runs");
        }

        #[tokio::test]
        async fn a_cli_that_cannot_answer_says_why() {
            let garbage = "printf '\\377\\376 {\\nnot json s3cr3t\\n'; exit 1";
            assert_eq!(Fake::new(garbage).ask().await, Err(FAIL_ENDED));
            assert_eq!(Fake::new("exit 127").ask().await, Err(FAIL_MISSING));
            let signed_out = r#"{"claude_code_version":"9.9.9","account":{"tokenSource":"none","apiProvider":"firstParty"}}"#;
            let fake = Fake::answering(signed_out, &[servers(&[])]);
            assert_eq!(fake.ask().await, Err(FAIL_SIGNED_OUT));
            let api_key = r#"{"claude_code_version":"9.9.9","account":{"tokenSource":"none","apiKeySource":"ANTHROPIC_API_KEY","apiProvider":"firstParty"}}"#;
            assert!(Fake::answering(api_key, &[servers(&[])])
                .ask()
                .await
                .is_ok());
            let no_version = Fake::answering("{}", &[servers(&[])]);
            assert_eq!(no_version.ask().await, Err(FAIL_OLD));
        }

        #[tokio::test]
        async fn an_answer_is_kept_and_asked_for_once() {
            let fake = Fake::answering(HELLO, &[servers(&[])]);
            let (one, two) = tokio::join!(fake.ask(), fake.ask());
            assert_eq!(one, two);
            fake.ask().await.unwrap();
            assert_eq!(fake.runs(), 1);
            fake.inventories.of(fake.dir.path(), true).await.unwrap();
            assert_eq!(fake.runs(), 2);
        }
    }
}
