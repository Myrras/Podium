//! The tools the user chose for an agent, and the lock that holds it to them.
//!
//! A [`ToolGrant`] stands with the job ([`crate::jobs`]), so every start of its
//! agent reads the same one. What the lock is made of, and what each part was
//! seen to stop, is in `docs/architecture/routines.md`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::agent::{
    absolute_path_rule, claude_config_dirs, podium_data_rules, AgentLaunchCtx, McpConnectInfo,
    CLAUDE_CODE, JOB_ASK_RULES, PUSH_DENY_RULES, SECRETS,
};
use crate::error::{CoreError, CoreResult};
use crate::mcp::JOB_TOOLS;
use crate::platform::WslBackend;
use crate::subagent::{kept_args, SubagentKind};

/// The Claude Code version the lock was tried on. An older one can miss a part
/// of it without a word.
const TESTED_VERSION: [u32; 3] = [2, 1, 358];

/// The name of Podium's own server in an agent's MCP config.
const PODIUM: &str = "podium";

/// As long as a tool name can be for the model.
const MAX_TOOL_NAME: usize = 128;
const MAX_SERVER_NAME: usize = 200;

/// What an agent reads when it calls a tool that was not chosen. It stands
/// between single quotes on a shell line.
const REFUSAL: &str = "This tool was not chosen for this agent, so Podium refuses it. Do not look \
     for another way: say in your result what you missed.";

/// Claude Code's own tools that can do something outside the conversation. The
/// ones that were not chosen are denied by name as well, which also holds
/// without hooks.
const BUILT_IN: &[&str] = &[
    "Bash",
    "PowerShell",
    "Monitor",
    "Read",
    "Grep",
    "Glob",
    "Edit",
    "Write",
    "NotebookEdit",
    "Agent",
    "WebFetch",
    "WebSearch",
    "SendMessage",
    "AskUserQuestion",
    "Workflow",
    "RemoteTrigger",
    "CronCreate",
    "Artifact",
];

/// What an agent that edits may not change in its project: with these it would
/// give itself, or a next session, a shell, or tell every later agent there
/// what to do. Podium starts what `podium.yml` says.
const NOT_EDITED: &[&str] = &[
    ".claude",
    ".git",
    ".mcp.json",
    "podium.yml",
    "CLAUDE.md",
    "CLAUDE.local.md",
    "AGENTS.md",
    // Of Auggie.
    ".augment",
    ".augment-guidelines",
];

/// Which files an agent may use.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FileAccess {
    #[default]
    None,
    /// The project folder and the user's skills.
    Read,
    /// The same, and it changes files in the project folder.
    Edit,
}

/// The tools the user chose for an agent. It has no others.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ToolGrant {
    /// By their exact names: `mcp__selene__run_query`.
    pub mcp: Vec<String>,
    pub files: FileAccess,
    /// With a shell there is no real limit: it can do what the user can.
    pub shell: bool,
    /// Sub-agents of the CLI's own, which are held to the same tools.
    pub subagents: bool,
    /// Tools that were known when the agent was started and not chosen.
    pub denied_tools: Vec<String>,
    /// The names of the servers of which nothing was chosen. They do not start.
    pub denied_servers: Vec<String>,
    /// The servers in the project's `.mcp.json` that the user did not approve in
    /// Claude Code. Apart, since one of their own can have the same name.
    pub denied_project_servers: Vec<String>,
}

fn refused(why: impl Into<String>) -> CoreError {
    CoreError::InvalidInput(why.into())
}

/// Whether `name` can be the exact name of an MCP tool in Claude Code, which
/// has only these characters. It ends up in a regular expression, in permission
/// rules and on a shell line, and none of them has a meaning there.
fn is_mcp_tool(name: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let parts = name.strip_prefix("mcp__").and_then(|n| n.split_once("__"));
    name.len() <= MAX_TOOL_NAME
        && name.chars().all(plain)
        && parts.is_some_and(|(server, tool)| !server.is_empty() && !tool.is_empty())
}

/// Whether this can be the name of an MCP server. Unlike a tool it can be any
/// text ("claude.ai Slack"), which only goes in the settings as a JSON string.
fn is_server(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_SERVER_NAME
        && name.trim() == name
        && !name.chars().any(char::is_control)
}

impl ToolGrant {
    /// Whether these are names that the lock can be made of.
    pub fn check(&self) -> CoreResult<()> {
        let mut tools = self.mcp.iter().chain(&self.denied_tools);
        if let Some(tool) = tools.find(|tool| !is_mcp_tool(tool)) {
            return Err(refused(format!("{tool:?} is not the name of an MCP tool")));
        }
        if let Some(server) = self.denied_servers.iter().find(|name| !is_server(name)) {
            return Err(refused(format!(
                "{server:?} is not the name of an MCP server"
            )));
        }
        for tool in &self.mcp {
            if tool.starts_with(&podium_tool("")) {
                return Err(refused(format!("{tool} is Podium's own, not to be chosen")));
            }
            if self.denied_tools.contains(tool) {
                return Err(refused(format!("{tool} is both chosen and denied")));
            }
        }
        Ok(())
    }

    /// Whether an agent on `adapter` and this backend can be held to these
    /// tools. One that cannot does not start.
    pub(crate) fn check_place(&self, adapter: &str, wsl: Option<&WslBackend>) -> CoreResult<()> {
        self.check()?;
        if adapter != CLAUDE_CODE.id {
            return Err(refused(
                "an agent with chosen tools runs on Claude Code only: no other one can be held \
                 to them",
            ));
        }
        // The hook runs `/bin/sh`, and nobody saw it hold there.
        if cfg!(windows) || wsl.is_some() {
            return Err(refused(
                "an agent with chosen tools does not run on Windows or WSL yet",
            ));
        }
        Ok(())
    }

    /// Whether it may change files itself or with a shell.
    pub(crate) fn changes_files(&self) -> bool {
        self.files == FileAccess::Edit || self.shell
    }

    /// The tools it has on Podium's own server, on every route.
    pub(crate) fn podium_tools(&self) -> &'static [&'static str] {
        const WITH_WORKTREE: [&str; 4] =
            [JOB_TOOLS[0], JOB_TOOLS[1], JOB_TOOLS[2], "create_worktree"];
        match self.files {
            FileAccess::Edit => &WITH_WORKTREE,
            _ => &JOB_TOOLS,
        }
    }

    /// Claude Code's own tools it has. `ToolSearch` only finds the others.
    fn cli_tools(&self) -> Vec<&'static str> {
        let files: &[&str] = match self.files {
            FileAccess::None => &[],
            FileAccess::Read => &["Read", "Grep", "Glob"],
            FileAccess::Edit => &["Read", "Grep", "Glob", "Edit", "Write", "NotebookEdit"],
        };
        let mut tools = vec!["ToolSearch"];
        tools.extend(files);
        tools.extend(self.shell.then_some("Bash"));
        tools.extend(self.subagents.then_some("Agent"));
        tools
    }

    /// Every tool it has, for the agent to read.
    pub(crate) fn names(&self) -> Vec<String> {
        let own = self.podium_tools().iter().map(|tool| podium_tool(tool));
        let cli = self.cli_tools().into_iter().map(String::from);
        self.mcp.iter().cloned().chain(own).chain(cli).collect()
    }

    /// The CLI args besides the ones Podium adds to every launch. As in
    /// [`crate::subagent::only_read_args`], of the user's own and the
    /// project's only the model and the effort stay. `kind` for one without a
    /// project: like any helper it takes no settings from the folder they share.
    pub(crate) fn args(
        &self,
        kind: Option<SubagentKind>,
        args: &[String],
        user_default_args: &[String],
    ) -> Vec<String> {
        let mut own = kept_args(kind, args, user_default_args);
        own.extend(["--tools".to_string(), self.cli_tools().join(",")]);
        own.extend(["--permission-mode", "dontAsk"].map(String::from));
        if kind.is_some() {
            own.extend(["--setting-sources", "user"].map(String::from));
        }
        own
    }

    /// The `--settings`. The user's own load next to them, with their hooks and
    /// skills; `hooks` are Podium's others.
    ///
    /// What holds is the hook that refuses every tool but these. An allow rule,
    /// a hook that answers "allow", a skill and a permission mode all give way
    /// to it, and it sees a tool that a server adds later. The rest stands behind
    /// it, for when it does not run.
    pub(crate) fn settings(
        &self,
        ctx: &AgentLaunchCtx,
        mcp: &McpConnectInfo,
        hooks: Option<Value>,
    ) -> CoreResult<String> {
        self.settings_with(ctx, mcp, hooks, &claude_config_dirs())
    }

    fn settings_with(
        &self,
        ctx: &AgentLaunchCtx,
        mcp: &McpConnectInfo,
        hooks: Option<Value>,
        config_dirs: &[PathBuf],
    ) -> CoreResult<String> {
        let has = self.names();
        let within = |tool: &str, dir: &Path, what: &str| {
            format!(
                "{tool}({}/{what})",
                absolute_path_rule(&dir.to_string_lossy())
            )
        };
        let root = ctx.project_root;

        let mut allow = self.mcp.clone();
        allow.extend(self.podium_tools().iter().map(|tool| podium_tool(tool)));
        allow.extend(self.shell.then(|| "Bash".to_string()));
        allow.extend(self.subagents.then(|| "Agent".to_string()));

        let built_in = BUILT_IN.iter().map(|tool| tool.to_string());
        let others = self.denied_tools.iter().cloned().chain(built_in);
        let mut deny: Vec<String> = others.filter(|tool| !has.contains(tool)).collect();
        deny.extend(SECRETS.iter().map(|path| format!("Read(//{path})")));
        for rule in podium_data_rules(ctx, mcp)? {
            deny.push(rule.replacen("Read", "Edit", 1));
            deny.push(rule);
        }
        if self.shell {
            let git = PUSH_DENY_RULES.iter().chain(JOB_ASK_RULES);
            deny.extend(git.map(|rule| rule.to_string()));
        }

        if self.subagents {
            // A session on another machine, which has none of this.
            deny.push("Agent(isolation:remote)".to_string());
        }

        let mut permissions = json!({
            // Whatever the user's own rules let these tools do elsewhere. With a
            // shell this would only refuse ordinary lines: it can read anyway.
            "blockReadsOutsideWorkingDirectories": !self.shell,
            "blockWritesOutsideWorkingDirectories": true,
        });
        if self.files != FileAccess::None {
            allow.push(within("Read", root, "**"));
            // A folder outside the project can only be read when it counts as a
            // working one too. With `--add-dir` the CLI would ask about it.
            let skills = skill_folders(config_dirs);
            for folder in &skills {
                allow.push(within("Read", folder, "**"));
                deny.push(within("Edit", folder, "**"));
            }
            permissions["additionalDirectories"] = json!(skills);
        }
        if self.files == FileAccess::Edit {
            for dir in config_dirs {
                deny.push(within("Edit", dir, "**"));
            }
            allow.push(within("Edit", root, "**"));
            for kept in NOT_EDITED {
                deny.push(within("Edit", root, &format!("**/{kept}")));
            }
        }
        permissions["allow"] = json!(allow);
        permissions["deny"] = json!(deny);

        // Not as a shell line: the user's `CLAUDE_CODE_SHELL_PREFIX` goes around
        // those, and one that drops the exit code lets everything through. When
        // it cannot run at all the call is refused as well.
        let refuse = json!([{
            "type": "command",
            "command": "/bin/sh",
            "args": ["-c", format!("echo '{REFUSAL}' >&2; exit 2")],
            "onFailure": "block",
        }]);
        let mut names = has;
        // An older name of `Agent`, which the CLI also tries.
        names.extend(self.subagents.then(|| "Task".to_string()));
        let mut hooks = hooks.unwrap_or_else(|| json!({}));
        hooks["PreToolUse"] = json!([{
            "matcher": format!("^(?!(?:{})$).*", names.join("|")),
            "hooks": refuse,
        }]);
        if !self.shell {
            // The shell lines in a skill never come by the hook above.
            hooks["PreSkillShellCommand"] = json!([{ "hooks": refuse }]);
        }
        let servers = self.denied_servers.iter().filter(|name| *name != PODIUM);
        let servers: Vec<Value> = servers.map(|name| json!({ "serverName": name })).collect();
        let settings = json!({
            "hooks": hooks,
            // Over a `true` in the user's own or the project's settings.
            "disableAllHooks": false,
            "disableSkillShellExecution": !self.shell,
            "permissions": permissions,
            "deniedMcpServers": servers,
            // Also: no question about them, which nobody would answer.
            "disabledMcpjsonServers": self.denied_project_servers,
            // The CLI writes there without asking, and every later session of
            // the user reads it.
            "autoMemoryEnabled": false,
            // In a pane of its own a teammate is a session without this lock.
            "teammateMode": "in-process",
        });
        Ok(settings.to_string())
    }
}

/// The exact name of a tool on Podium's own server.
fn podium_tool(tool: &str) -> String {
    format!("mcp__{PODIUM}__{tool}")
}

/// The folders with the user's skills, in every config folder an agent may turn
/// out to use, as written and, behind a symlink, where they really are.
fn skill_folders(config_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = Vec::new();
    let mut add = |folder: PathBuf| {
        if folder.is_dir() && !folders.contains(&folder) {
            folders.push(folder);
        }
    };
    for skills in config_dirs.iter().map(|dir| dir.join("skills")) {
        let Ok(real) = dunce::canonicalize(&skills) else {
            continue;
        };
        for entry in std::fs::read_dir(&skills).into_iter().flatten().flatten() {
            let target = dunce::canonicalize(entry.path()).ok();
            target.filter(|t| !t.starts_with(&real)).map(&mut add);
        }
        add(skills);
        add(real);
    }
    folders
}

/// Whether the CLI that says this about its version (`2.1.358 (Claude Code)`,
/// after whatever the user's shell prints) is one that the lock holds on.
pub(crate) fn check_version(said: Option<&str>) -> CoreResult<()> {
    let version = said.and_then(|said| {
        let line = said
            .lines()
            .rev()
            .find(|line| line.contains("(Claude Code)"))?;
        let words: Vec<&str> = line.split_whitespace().collect();
        let at = words.iter().position(|word| *word == "(Claude")?;
        let parts = words.get(at.checked_sub(1)?)?.split('.');
        let parts: Vec<u32> = parts.map(|n| n.parse().ok()).collect::<Option<_>>()?;
        <[u32; 3]>::try_from(parts).ok()
    });
    let [major, minor, patch] = TESTED_VERSION;
    let needed = format!("an agent with chosen tools needs Claude Code {major}.{minor}.{patch}");
    match version {
        None => Err(refused(format!(
            "{needed}, and Podium could not tell which version is installed"
        ))),
        Some(version) if version < TESTED_VERSION => {
            let [major, minor, patch] = version;
            Err(refused(format!(
                "{needed} or later, and {major}.{minor}.{patch} is installed"
            )))
        }
        Some(_) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{AgentAdapter, AUGGIE};
    use crate::ids::{ProcessId, ProjectId};

    fn grant(mcp: &[&str]) -> ToolGrant {
        ToolGrant {
            mcp: mcp.iter().map(|tool| tool.to_string()).collect(),
            ..ToolGrant::default()
        }
    }

    #[test]
    fn only_the_names_of_tools_and_servers_pass() {
        let good = [
            "mcp__notes__look",
            "mcp__claude_ai_Slack__slack_send_message",
            "mcp__my-notes__run-query",
            "mcp__plugin_a_b__c__d",
        ];
        grant(&good).check().unwrap();
        let long = format!("mcp__notes__{}", "a".repeat(MAX_TOOL_NAME));
        for bad in [
            "",
            "Bash",
            "mcp__notes",
            "mcp__notes__",
            "mcp____look",
            "mcp__notes__*",
            "mcp__notes__.*",
            "mcp__notes__a|b",
            "mcp__notes__a,Bash",
            "mcp__notes__a)",
            "mcp__notes__a'; true '",
            "mcp__notes__a\n",
            "mcp__notes__l\u{f6}\u{f6}k",
            " mcp__notes__look",
            "mcp__podium__spawn_agent",
            "mcp__podium__job_done",
            &long,
        ] {
            assert!(grant(&[bad]).check().is_err(), "{bad:?}");
        }
        let denied = |tool: &str, server: &str| ToolGrant {
            denied_tools: vec![tool.to_string()],
            denied_servers: vec![server.to_string()],
            ..grant(&["mcp__notes__look"])
        };
        denied("mcp__notes__send", "claude.ai Slack")
            .check()
            .unwrap();
        assert!(denied("Bash(*)", "mail").check().is_err());
        // Which of the two did the user mean?
        assert!(denied("mcp__notes__look", "mail").check().is_err());
        for server in ["", " mail", "mail\n", "ma\u{1b}il"] {
            assert!(denied("mcp__notes__send", server).check().is_err());
        }
    }

    #[test]
    fn a_version_that_was_not_tried_is_refused() {
        for good in [
            "2.1.358 (Claude Code)",
            "2.1.359 (Claude Code)\n",
            "Welcome back\n\u{1b}[0m 3.0.0 (Claude Code)\nBye",
        ] {
            check_version(Some(good)).unwrap();
        }
        for bad in [
            "2.1.357 (Claude Code)",
            "1.9.999 (Claude Code)",
            "2.1 (Claude Code)",
            "2.1.358-beta (Claude Code)",
            "(Claude Code)",
            "9.9.9",
            "",
        ] {
            assert!(check_version(Some(bad)).is_err(), "{bad:?}");
        }
        assert!(check_version(None).is_err());
    }

    #[test]
    fn on_the_wire_it_is_camel_case_and_nothing_is_the_least() {
        let read: ToolGrant = serde_json::from_str("{}").unwrap();
        assert_eq!(read, ToolGrant::default());
        assert_eq!(
            (read.files, read.shell, read.subagents),
            (FileAccess::None, false, false)
        );
        let full = ToolGrant {
            files: FileAccess::Edit,
            denied_servers: vec!["mail".to_string()],
            denied_project_servers: vec!["podium".to_string(), "a b".to_string()],
            ..ToolGrant::default()
        };
        let wire = serde_json::to_value(&full).unwrap();
        assert_eq!(wire["files"], "edit");
        assert_eq!(wire["deniedServers"][0], "mail");
        assert_eq!(serde_json::from_value::<ToolGrant>(wire).unwrap(), full);
    }

    #[test]
    fn of_the_users_args_only_the_model_and_the_effort_stay() {
        let own = [
            "--model=opus",
            "--effort",
            "high",
            "--allowedTools",
            "Bash",
            "--permission-mode",
            "bypassPermissions",
            "--settings",
            "{}",
        ];
        let own = own.map(String::from);
        let everything = ToolGrant {
            files: FileAccess::Edit,
            shell: true,
            subagents: true,
            ..ToolGrant::default()
        };
        let line = |grant: &ToolGrant, kind| grant.args(kind, &own, &[]).join(" ");
        assert_eq!(
            line(&ToolGrant::default(), None),
            "--model opus --effort high --tools ToolSearch --permission-mode dontAsk"
        );
        assert_eq!(
            line(&everything, None),
            "--model opus --effort high --tools \
             ToolSearch,Read,Grep,Glob,Edit,Write,NotebookEdit,Bash,Agent --permission-mode dontAsk"
        );
        let office = ToolGrant::default().args(Some(SubagentKind::Full), &[], &[]);
        assert_eq!(office[0], "--model");
        assert_eq!(office[office.len() - 2..], ["--setting-sources", "user"]);
    }

    /// A launch in `root` with Podium's data in `data`.
    fn with_ctx<T>(grant: &ToolGrant, look: impl Fn(&AgentLaunchCtx, &McpConnectInfo) -> T) -> T {
        let dir = tempfile::tempdir().unwrap();
        let mcp = McpConnectInfo {
            url: "http://127.0.0.1:1".to_string(),
            token: "sample".to_string(),
            config_dir: dir.path().join("data/mcp"),
        };
        let extra = grant.args(None, &[], &[]);
        look(
            &AgentLaunchCtx {
                project_id: ProjectId::new(),
                process_id: ProcessId::new(),
                project_root: Path::new("/sample/webshop"),
                wsl: None,
                prompt: Some("Look"),
                extra_args: &extra,
                command_override: None,
                mcp: Some(&mcp),
                named: true,
                worktree: false,
                worktree_name: None,
                suggest_worktree: false,
                subagent: None,
                on_job: true,
                may_draft: false,
                only_reads: false,
                grant: Some(grant),
                job_files: &[],
                caller_key: Some("sample"),
            },
            &mcp,
        )
    }

    fn settings(grant: &ToolGrant, config_dirs: &[PathBuf]) -> Value {
        with_ctx(grant, |ctx, mcp| {
            let hooks = json!({ "Stop": [], "PreToolUse": [{ "hooks": [] }] });
            let settings = grant.settings_with(ctx, mcp, Some(hooks), config_dirs);
            serde_json::from_str(&settings.unwrap()).unwrap()
        })
    }

    fn rules(settings: &Value, kind: &str) -> Vec<String> {
        serde_json::from_value(settings["permissions"][kind].clone()).unwrap()
    }

    #[test]
    fn the_hook_lets_only_the_chosen_tools_by() {
        let settings = settings(&grant(&["mcp__notes__look"]), &[]);
        let own = "mcp__podium__job_update|mcp__podium__job_ask|mcp__podium__job_done";
        assert_eq!(
            settings["hooks"]["PreToolUse"],
            json!([{
                "matcher": format!("^(?!(?:mcp__notes__look|{own}|ToolSearch)$).*"),
                "hooks": [{
                    "type": "command", "command": "/bin/sh",
                    "args": ["-c", format!("echo '{REFUSAL}' >&2; exit 2")],
                    "onFailure": "block",
                }],
            }])
        );
        assert!(!REFUSAL.contains('\''));
        // Podium's own others stay.
        assert_eq!(settings["hooks"]["Stop"], json!([]));
        assert_eq!(settings["disableAllHooks"], false);
        // A shell line in a skill comes by neither of the rules for `Bash`.
        assert_eq!(
            settings["hooks"]["PreSkillShellCommand"][0]["hooks"],
            settings["hooks"]["PreToolUse"][0]["hooks"]
        );
        assert_eq!(settings["disableSkillShellExecution"], true);
        assert_eq!(settings["autoMemoryEnabled"], false);
        assert_eq!(settings["teammateMode"], "in-process");
    }

    #[test]
    fn what_was_not_chosen_is_denied_by_name_too() {
        let settings = settings(
            &ToolGrant {
                denied_tools: vec!["mcp__notes__send".to_string()],
                denied_servers: vec!["claude.ai Mail".to_string(), PODIUM.to_string()],
                denied_project_servers: vec!["mine".to_string(), PODIUM.to_string()],
                ..grant(&["mcp__notes__look"])
            },
            &[],
        );
        assert_eq!(settings["disabledMcpjsonServers"], json!(["mine", PODIUM]));
        let allow = rules(&settings, "allow");
        assert_eq!(
            allow,
            [
                "mcp__notes__look",
                "mcp__podium__job_update",
                "mcp__podium__job_ask",
                "mcp__podium__job_done"
            ]
        );
        let deny = rules(&settings, "deny");
        for tool in BUILT_IN
            .iter()
            .chain(&["mcp__notes__send", "Read(//**/.env)"])
        {
            assert!(deny.iter().any(|rule| rule == tool), "{tool}");
        }
        assert!(deny.iter().any(|r| r.ends_with("/data/mcp/**)")));
        // Without its own server it could not hand in a result.
        assert_eq!(
            settings["deniedMcpServers"],
            json!([{ "serverName": "claude.ai Mail" }])
        );
        let rights = &settings["permissions"];
        assert_eq!(rights["blockReadsOutsideWorkingDirectories"], true);
        assert_eq!(rights["blockWritesOutsideWorkingDirectories"], true);
        assert_eq!(rights.get("additionalDirectories"), None);
    }

    #[test]
    #[cfg_attr(windows, ignore = "such an agent does not start on Windows")]
    fn files_are_those_of_the_project_and_the_users_skills() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let config = home.join("config");
        std::fs::create_dir_all(config.join("skills/export")).unwrap();
        let at = |path: &Path, what: &str| {
            format!("{}/{what}", absolute_path_rule(&path.to_string_lossy()))
        };
        let own = "//sample/webshop";
        let dirs = [config.clone(), home.join("not-there")];

        let mut chosen = grant(&[]);
        chosen.files = FileAccess::Read;
        let read = settings(&chosen, &dirs);
        let (allow, deny) = (rules(&read, "allow"), rules(&read, "deny"));
        let skills = config.join("skills");
        assert!(allow.contains(&format!("Read({own}/**)")));
        assert!(allow.contains(&format!("Read({})", at(&skills, "**"))));
        assert!(!allow.iter().any(|rule| rule.starts_with("Edit")));
        assert!(deny.contains(&"Edit".to_string()) && !deny.contains(&"Read".to_string()));
        assert_eq!(
            read["permissions"]["additionalDirectories"],
            json!([skills])
        );

        chosen.files = FileAccess::Edit;
        let edit = settings(&chosen, &dirs);
        let (allow, deny) = (rules(&edit, "allow"), rules(&edit, "deny"));
        assert!(allow.contains(&format!("Edit({own}/**)")));
        assert!(allow.contains(&"mcp__podium__create_worktree".to_string()));
        assert!(!deny.contains(&"Edit".to_string()));
        for path in NOT_EDITED {
            assert!(deny.contains(&format!("Edit({own}/**/{path})")), "{path}");
        }
        assert!(deny.contains(&format!("Edit({})", at(&config, "**"))));
        assert!(!deny.contains(&"Bash(git tag *)".to_string()));
    }

    #[test]
    #[cfg(unix)]
    fn a_skills_folder_is_also_known_by_where_it_really_is() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let link = |from: &Path, to: &Path| std::os::unix::fs::symlink(from, to).unwrap();
        for dir in ["a/skills/plain", "b", "elsewhere"] {
            std::fs::create_dir_all(home.join(dir)).unwrap();
        }
        link(&home.join("elsewhere"), &home.join("a/skills/linked"));
        link(&home.join("a/skills"), &home.join("b/skills"));
        let dirs = [home.join("a"), home.join("b"), home.join("c")];
        assert_eq!(
            skill_folders(&dirs),
            ["elsewhere", "a/skills", "b/skills"].map(|dir| home.join(dir))
        );
    }

    #[test]
    fn with_a_shell_merges_and_tags_are_denied() {
        let mut chosen = grant(&[]);
        chosen.shell = true;
        chosen.subagents = true;
        let settings = settings(&chosen, &[]);
        let deny = rules(&settings, "deny");
        for rule in PUSH_DENY_RULES.iter().chain(JOB_ASK_RULES) {
            assert!(deny.iter().any(|r| r == rule), "{rule}");
        }
        assert!(!deny.contains(&"Bash".to_string()));
        assert!(!deny.contains(&"Agent".to_string()));
        assert!(deny.contains(&"Agent(isolation:remote)".to_string()));
        assert_eq!(settings["permissions"].get("ask"), None);
        assert_eq!(settings["hooks"].get("PreSkillShellCommand"), None);
        assert_eq!(settings["disableSkillShellExecution"], false);
        let matcher = &settings["hooks"]["PreToolUse"][0]["matcher"];
        assert!(matcher.as_str().unwrap().ends_with("|Bash|Agent|Task)$).*"));
    }

    #[test]
    #[cfg_attr(windows, ignore = "refused there before anything else")]
    fn a_launch_that_cannot_hold_it_is_refused() {
        let chosen = grant(&["mcp__notes__look"]);
        with_ctx(&chosen, |ctx, _| {
            CLAUDE_CODE.build_launch(ctx).unwrap();
            let refused = |ctx: &AgentLaunchCtx, adapter: &dyn AgentAdapter| {
                assert!(adapter.build_launch(ctx).is_err());
            };
            refused(ctx, &AUGGIE);
            refused(&AgentLaunchCtx { mcp: None, ..*ctx }, &CLAUDE_CODE);
            // Settings of its own would take the place of the lock.
            let own = ["--settings={}".to_string()];
            let own = AgentLaunchCtx {
                extra_args: &own,
                ..*ctx
            };
            refused(&own, &CLAUDE_CODE);
            let wsl = WslBackend::for_tests("Ubuntu");
            let wsl = AgentLaunchCtx {
                wsl: Some(&wsl),
                ..*ctx
            };
            refused(&wsl, &CLAUDE_CODE);
        });
    }

    #[test]
    #[cfg(windows)]
    fn it_does_not_start_on_windows() {
        assert!(grant(&[]).check_place(CLAUDE_CODE.id, None).is_err());
    }
}
