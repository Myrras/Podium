//! Which MCP servers, tools and skills the user's Claude Code has in a place:
//! what a routine can be given.
//!
//! One headless run of the CLI in that folder, started like an agent there,
//! asked over its control channel (`initialize`, `mcp_status`): no prompt, so
//! no model call, and no tool is called.
//!
//! Headless the CLI asks nobody anything: it runs the hooks and the `.mcp.json`
//! servers of any folder. So no hooks here, no project that the user did not
//! trust and no server in it that they did not approve, in Claude Code itself.
//!
//! What it answers holds secrets (a server's `config` has headers and tokens,
//! its `error` may have a URL with one, and there is the user's account). Only
//! the typed fields below are taken from it, nothing here logs, and every error
//! is Podium's own text.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Split};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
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
/// How long a server gets to start when the CLI is asked whether it is approved,
/// in ms. For the CLI's own `MCP_TIMEOUT`, which is half a minute without it.
const APPROVED_WITHIN: &str = "5000";

const FAIL_START: &str = "the claude CLI could not be started";
const FAIL_MISSING: &str = "the claude CLI was not found";
const FAIL_ENDED: &str =
    "the claude CLI stopped without an answer; check that it is installed and \
                          up to date";
const FAIL_OLD: &str = "this claude CLI is too old for routines; update Claude Code";
const FAIL_SIGNED_OUT: &str = "the claude CLI is not signed in; run claude and use /login";
const FAIL_TIMEOUT: &str = "the claude CLI took too long to answer";
const FAIL_UNREADABLE: &str = "the claude CLI answered in a way Podium does not understand";
const FAIL_NOT_TRUSTED: &str =
    "Claude Code does not trust the folder of this project yet; start an agent in it once and say \
     yes when Claude Code asks whether you trust the folder";
const FAIL_MCP_JSON: &str = "the .mcp.json of this project cannot be read";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Inventory {
    pub cli_version: String,
    /// Without Podium's own: a job gets its tools by itself.
    pub servers: Vec<InventoryServer>,
    pub skills: Vec<InventorySkill>,
    /// The servers in the project's `.mcp.json` that are not approved, or may
    /// not be: nothing starts them.
    #[serde(skip)]
    pub unapproved: Vec<String>,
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
    /// In a project's `.mcp.json`, and the user did not say yes to it in Claude
    /// Code. Not started.
    NotApproved,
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
    /// `ours`: the office folder, scrubbed first. It has the user's own servers
    /// and skills only, as its agents do. Any other has to be trusted.
    pub async fn of(
        &self,
        place: &Path,
        ours: bool,
        fresh: bool,
    ) -> Result<Inventory, &'static str> {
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
            let inventory = run(&self.command, place, ours, self.limit).await?;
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
async fn run(
    command: &str,
    place: &Path,
    ours: bool,
    limit: Duration,
) -> Result<Inventory, &'static str> {
    let command = crate::platform::quote_arg(command).map_err(|_| FAIL_START)?;
    let its = match ours {
        true => BTreeMap::new(),
        false => {
            trusted(&command, place, limit).await?;
            project_servers(&command, place, limit).await?
        }
    };
    let names: Vec<&String> = its.iter().filter_map(|(n, no)| no.map(|_| n)).collect();
    // As the user's "no" to the question whether to use them. One of their own
    // with the same name stays.
    let settings = json!({ "disableAllHooks": true, "disabledMcpjsonServers": names });
    let settings = crate::platform::quote_arg(&settings.to_string()).map_err(|_| FAIL_START)?;
    let sources = ["", " --setting-sources user"][usize::from(ours)];
    let line = format!(
        "{command} -p --input-format stream-json --output-format stream-json --verbose \
         --no-session-persistence{sources} --settings {settings}"
    );
    let (mut child, tree) = start(command_in(place, &line)?)?;
    let mut cli = Cli {
        stdin: child.stdin.take().expect("stdin piped"),
        out: BufReader::new(child.stdout.take().expect("stdout piped")).split(b'\n'),
        asked: 0,
    };
    let mut answer = inventory(&mut cli, limit, its).await;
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

/// `line`, a CLI with its arguments, to run in `place`.
fn command_in(place: &Path, line: &str) -> Result<Command, &'static str> {
    let cli = crate::platform::cli_command(Some(place), line).map_err(|_| FAIL_START)?;
    #[cfg(unix)]
    let cli = in_own_group(cli);
    Ok(crate::router::prepare(Some(place), cli))
}

/// Start it, with what ends all of it.
fn start(mut command: Command) -> Result<(Child, Option<Tree>), &'static str> {
    let child = crate::platform::spawn_gated(|| command.spawn()).map_err(|_| FAIL_START)?;
    let tree = child.id().map(Tree);
    Ok((child, tree))
}

/// What the CLI says to `line`; `None` when it took too long.
async fn said(place: &Path, line: &str, limit: Duration) -> Result<Option<String>, &'static str> {
    let mut command = command_in(place, line)?;
    command.env("MCP_TIMEOUT", APPROVED_WITHIN);
    // The tree goes first, while the child still holds its process group.
    let (mut child, _tree) = start(command)?;
    drop(child.stdin.take());
    let mut out = Vec::new();
    let mut stdout = child.stdout.take().expect("stdout piped");
    let all = async {
        let _ = stdout.read_to_end(&mut out).await;
        child.wait().await
    };
    let Ok(ended) = timeout(limit, all).await else {
        return Ok(None);
    };
    match ended.ok().and_then(|status| status.code()) {
        Some(127) => Err(FAIL_MISSING),
        _ => Ok(Some(String::from_utf8_lossy(&out).into_owned())),
    }
}

/// The scope and the status that `claude mcp get` gives the server `name`. They
/// come before anything a server's own config says.
fn standing<'a>(said: &'a str, name: &str) -> Option<(&'a str, &'a str)> {
    let mut lines = said.lines().map(str::trim_end);
    lines.find(|line| line.strip_suffix(':') == Some(name))?;
    let scope = lines.next()?.strip_prefix("  Scope: ")?;
    Some((scope, lines.next()?.strip_prefix("  Status: ")?))
}

/// A plugin with one server that cannot start. In a folder that the user does
/// not trust the CLI does not even try, and says so: nothing else in it tells,
/// and only the CLI knows which of its config folders counts here.
struct Probe(PathBuf);

impl Probe {
    const SERVER: &str = "plugin:podium-trust:none";

    fn new() -> std::io::Result<Self> {
        let dir = std::env::temp_dir().join(format!("podium-trust-{}", uuid::Uuid::new_v4()));
        // Not one that somebody else made.
        std::fs::create_dir(&dir)?;
        let probe = Self(dir);
        std::fs::create_dir(probe.0.join(".claude-plugin"))?;
        let plugin = json!({ "name": "podium-trust", "version": "1.0.0" });
        std::fs::write(
            probe.0.join(".claude-plugin/plugin.json"),
            plugin.to_string(),
        )?;
        let servers = json!({ "mcpServers": { "none": { "command": "podium-no-such-program" } } });
        std::fs::write(probe.0.join(".mcp.json"), servers.to_string())?;
        Ok(probe)
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Whether the user trusts `place` in Claude Code, as it says itself.
async fn trusted(command: &str, place: &Path, limit: Duration) -> Result<(), &'static str> {
    let probe = Probe::new().map_err(|_| FAIL_START)?;
    let dir = crate::platform::backend_path_in(crate::platform::wsl(), &probe.0);
    let dir = dir.and_then(|dir| crate::platform::quote_arg(&dir));
    let dir = dir.map_err(|_| FAIL_START)?;
    let version = format!("{command} --version");
    let server = Probe::SERVER;
    let get = format!("{command} --plugin-dir {dir} mcp get {server}");
    let (version, get) = tokio::join!(said(place, &version, limit), said(place, &get, limit));
    let (version, get) = (version?.ok_or(FAIL_TIMEOUT)?, get?.ok_or(FAIL_TIMEOUT)?);
    // An older one starts it in any folder.
    crate::tool_grant::check_version(Some(&version)).map_err(|_| FAIL_OLD)?;
    match standing(&get, server) {
        Some((_, status)) if status.contains("Failed to connect") => Ok(()),
        Some((_, status)) if status.contains("not trusted") => Err(FAIL_NOT_TRUSTED),
        _ => Err(FAIL_UNREADABLE),
    }
}

/// The names in every `.mcp.json` that counts for `place`: its own and those of
/// the folders above.
fn names_in(place: &Path) -> Result<BTreeSet<String>, &'static str> {
    let place = dunce::canonicalize(place).map_err(|_| FAIL_MCP_JSON)?;
    let mut names = BTreeSet::new();
    for dir in place.ancestors() {
        let raw = match std::fs::read_to_string(dir.join(".mcp.json")) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err(FAIL_MCP_JSON),
        };
        let raw = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
        let file: Value = serde_json::from_str(raw).map_err(|_| FAIL_MCP_JSON)?;
        let servers = file["mcpServers"].as_object().into_iter().flatten();
        names.extend(servers.map(|(name, _)| name.clone()));
    }
    Ok(names)
}

/// The servers of [`names_in`], each with why it must not start: `None` when the
/// user approved it, as the CLI says itself.
async fn project_servers(
    command: &str,
    place: &Path,
    limit: Duration,
) -> Result<BTreeMap<String, Option<ServerStatus>>, &'static str> {
    let mut asking = tokio::task::JoinSet::new();
    let mut servers = BTreeMap::new();
    for name in names_in(place)? {
        // The CLI prints another name then.
        let quoted = crate::platform::quote_arg(&name);
        let Some(quoted) = quoted.ok().filter(|_| !name.contains(char::is_control)) else {
            servers.insert(name, Some(ServerStatus::NotApproved));
            continue;
        };
        let line = format!("{command} mcp get -- {quoted}");
        let place = place.to_path_buf();
        asking.spawn(async move { (said(&place, &line, limit).await, name) });
    }
    while let Some(asked) = asking.join_next().await {
        let (said, name) = asked.map_err(|_| FAIL_ENDED)?;
        let why_not = match said?.as_deref().map(|said| standing(said, &name)) {
            None => Some(ServerStatus::Pending),
            // In another scope it is one of the user's own with this name.
            Some(Some((scope, status))) if scope.starts_with("Project config") => {
                let approved = ["Connected", "Failed to connect", "Needs authentication"];
                match approved.iter().any(|said| status.contains(said)) {
                    true => None,
                    false if status.contains("Disabled") => Some(ServerStatus::Disabled),
                    false => Some(ServerStatus::NotApproved),
                }
            }
            Some(_) => Some(ServerStatus::NotApproved),
        };
        servers.insert(name, why_not);
    }
    Ok(servers)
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
    commands: Vec<SlashCommand>,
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
struct SlashCommand {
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
    #[serde(default)]
    scope: String,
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

async fn inventory(
    cli: &mut Cli,
    limit: Duration,
    mut its: BTreeMap<String, Option<ServerStatus>>,
) -> Result<Inventory, &'static str> {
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
    // One that came into the project just now, or that Podium did not see there.
    for server in servers.iter().filter(|server| server.scope == "project") {
        let known = its.entry(server.name.clone());
        known.or_insert(Some(ServerStatus::NotApproved));
    }
    let not_approved = |server: &Server| {
        server.scope == "project" && its.get(&server.name).is_some_and(Option::is_some)
    };
    servers.retain(|server| !not_approved(server));
    let mut servers: Vec<_> = servers.into_iter().map(server).collect();
    let mut unapproved = Vec::new();
    for (name, why_not) in its {
        let Some(status) = why_not else { continue };
        // Else the user has one of their own by this name.
        if !servers.iter().any(|server| server.name == name) {
            servers.push(InventoryServer {
                name: name.clone(),
                status,
                tools: Vec::new(),
            });
        }
        unapproved.push(name);
    }
    servers.retain(|server| server.name != crate::mcp::install::SERVER_NAME);
    Ok(Inventory {
        cli_version,
        servers,
        unapproved,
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
        let found = Inventories::new("claude").of(&dir, false, false).await;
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

        /// What it says to the other questions, as 2.1.358 words it.
        const OTHERS: &str = r#"
case "$*" in
--version) echo '9.9.9 (Claude Code)'; exit ;;
*'mcp get '*)
  cd "$(dirname "$0")"
  for name; do :; done
  echo 'hello from a shell profile'
  cat "get-$name" 2>/dev/null && exit
  printf '%s:\n  Scope: Dynamic config\n  Status: ✘ Failed to connect\n' "$name"
  exit ;;
esac
"#;

        struct Fake {
            dir: tempfile::TempDir,
            inventories: Inventories,
        }

        impl Fake {
            /// A CLI that does `body`.
            fn new(body: &str) -> Self {
                let dir = tempfile::tempdir().unwrap();
                let script = dir.path().join("fake-claude");
                crate::test_exe::write_exe(&script, &format!("#!/bin/sh\n{OTHERS}{body}\n"));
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
                let body = r#"
cd "$(dirname "$0")"
printf '%s\n' "$@" > args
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
                let body = format!("#!/bin/sh\n{OTHERS}{body}");
                crate::test_exe::write_exe(&path("fake-claude"), &body);
                fake
            }

            async fn ask(&self) -> Result<Inventory, &'static str> {
                self.inventories.of(self.dir.path(), false, false).await
            }

            /// What it says about the server `name`.
            fn says(&self, name: &str, scope: &str, status: &str) {
                let said = format!("{name}:\n  Scope: {scope}\n  Status: {status}\n");
                std::fs::write(self.dir.path().join(format!("get-{name}")), said).unwrap();
            }

            /// The `--settings` of the last run that lists.
            fn settings(&self) -> Value {
                let args = std::fs::read_to_string(self.dir.path().join("args")).unwrap();
                let settings = args.lines().skip_while(|arg| *arg != "--settings").nth(1);
                serde_json::from_str(settings.unwrap()).unwrap()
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

        const NOT_TRUSTED: &str = "- Not checked (folder not trusted; run `claude` here)";
        const PROJECT: &str = "Project config (shared via .mcp.json)";

        #[tokio::test]
        async fn a_folder_that_is_not_trusted_is_not_listed() {
            let fake = Fake::answering(HELLO, &[servers(&[])]);
            fake.says(Probe::SERVER, "Dynamic config", NOT_TRUSTED);
            assert_eq!(fake.ask().await, Err(FAIL_NOT_TRUSTED));
            fake.says(Probe::SERVER, "Dynamic config", "something new");
            assert_eq!(fake.ask().await, Err(FAIL_UNREADABLE));
            assert_eq!(fake.runs(), 0);
            // The office is Podium's own, without anything of the folder.
            let ours = fake.inventories.of(fake.dir.path(), true, false).await;
            assert!(ours.is_ok());
            let args = std::fs::read_to_string(fake.dir.path().join("args")).unwrap();
            assert!(args.contains("--setting-sources\nuser\n"), "{args}");
            assert_eq!(fake.settings()["disableAllHooks"], true);
        }

        #[tokio::test]
        async fn a_server_the_user_did_not_approve_is_not_started() {
            let of_project = |name: &str| {
                let server = server(name, "connected");
                server.replacen('{', r#"{"scope":"project","#, 1)
            };
            let fake = Fake::answering(
                HELLO,
                &[servers(&[
                    of_project("shop"),
                    server("mine", "connected"),
                    // Came in just now.
                    of_project("sneaky"),
                ])],
            );
            let config = r#"{"mcpServers":{"shop":{},"mine":{},"off":{},"-x y":{},"a\nb":{}}}"#;
            std::fs::write(fake.dir.path().join(".mcp.json"), config).unwrap();
            fake.says("shop", PROJECT, "✘ Failed to connect");
            fake.says(
                "mine",
                "User config (available in all your projects)",
                "✔ Connected",
            );
            fake.says("off", PROJECT, "⊘ Disabled for this project");
            fake.says("-x y", PROJECT, "⏸ Pending approval (run `claude` here)");
            let found = fake.ask().await.unwrap();
            let names: Vec<_> = found.servers.iter().map(|s| (&*s.name, s.status)).collect();
            assert_eq!(
                names,
                [
                    ("shop", ServerStatus::Connected),
                    ("mine", ServerStatus::Connected),
                    ("-x y", ServerStatus::NotApproved),
                    ("a\nb", ServerStatus::NotApproved),
                    ("off", ServerStatus::Disabled),
                    ("sneaky", ServerStatus::NotApproved),
                ]
            );
            assert!(found.servers[2..].iter().all(|s| s.tools.is_empty()));
            assert_eq!(found.unapproved, ["-x y", "a\nb", "mine", "off", "sneaky"]);
            let settings = fake.settings();
            assert_eq!(settings["disableAllHooks"], true);
            let denied = json!(["-x y", "a\nb", "mine", "off"]);
            assert_eq!(settings["disabledMcpjsonServers"], denied);
            let wire = serde_json::to_string(&found).unwrap();
            assert!(wire.contains(r#""status":"notApproved""#), "{wire}");

            std::fs::write(fake.dir.path().join(".mcp.json"), "{ // mine").unwrap();
            let fresh = fake.inventories.of(fake.dir.path(), false, true).await;
            assert_eq!(fresh, Err(FAIL_MCP_JSON));
        }

        #[test]
        fn servers_of_the_folders_above_count_too() {
            let dir = tempfile::tempdir().unwrap();
            let inner = dir.path().join("a/b");
            std::fs::create_dir_all(&inner).unwrap();
            let config = |name: &str| format!("\u{feff}{{\"mcpServers\":{{\"{name}\":{{}}}}}}");
            std::fs::write(inner.join(".mcp.json"), config("near")).unwrap();
            std::fs::write(dir.path().join(".mcp.json"), config("far")).unwrap();
            let names: Vec<_> = names_in(&inner).unwrap().into_iter().collect();
            assert_eq!(names, ["far", "near"]);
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
            let none = Inventories::new("/no/such/claude");
            let here = tempfile::tempdir().unwrap();
            let none = none.of(here.path(), false, false).await;
            assert_eq!(none, Err(FAIL_MISSING));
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
            let fresh = fake.inventories.of(fake.dir.path(), false, true);
            fresh.await.unwrap();
            assert_eq!(fake.runs(), 2);
        }
    }
}
