//! What a Claude Code session of Podium's own may do with the user's MCP
//! servers, decided by Podium and not by the model or the user's settings. The
//! session that writes to a colleague (`orchestrator/outbox.rs`) and the one
//! that reads Slack and Teams ([`crate::sweep`]) run behind it.
//!
//! An `ask` rule for every MCP tool goes before any `allow`, in every
//! permission mode, and `--permission-prompt-tool` sends each question to
//! [`PATH`] on Podium's own server, with a key that only that one run knows.
//! When Podium cannot be reached, the CLI refuses the call.

use std::ops::Deref;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::agent::McpConnectInfo;
use crate::error::CoreResult;

/// Not behind the bearer tokens but behind the key of one run.
pub(crate) const PATH: &str = "/mcp-gate";

/// The MCP server that is asked, and its one tool.
pub(crate) const SERVER: &str = "podium_gate";
pub(crate) const TOOL: &str = "may_call";

/// Settings that send every MCP call to the gate. The user's hooks could change
/// a call or answer in Podium's place, so they are off.
pub(crate) fn settings() -> Value {
    json!({
        "disableAllHooks": true,
        "permissions": { "ask": ["mcp__*"] },
    })
}

/// The file of [`write_config`], removed when this is dropped.
pub(crate) struct ConfigFile(PathBuf);

impl Deref for ConfigFile {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for ConfigFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The 0600 MCP config of one run, with its key: keep it until the session ended.
pub(crate) fn write_config(mcp: &McpConnectInfo, name: &str, key: &str) -> CoreResult<ConfigFile> {
    let path = mcp.config_dir.join(format!("{name}.json"));
    let config = json!({ "mcpServers": { SERVER: {
        "type": "http",
        "url": format!("{}{PATH}", mcp.url.trim_end_matches('/')),
        "headers": { "Authorization": format!("Bearer {key}") },
    } } });
    // Before the write, so a half-written file goes too.
    let file = ConfigFile(path);
    crate::agent::write_private(&file, &config.to_string())?;
    Ok(file)
}

/// The CLI arguments that go with [`settings`].
pub(crate) fn args(config: &std::path::Path) -> CoreResult<String> {
    let config = crate::platform::backend_path_in(crate::platform::wsl(), config)?;
    Ok(format!(
        "--mcp-config {} --permission-prompt-tool mcp__{SERVER}__{TOOL} --permission-mode default",
        crate::platform::quote_arg(&config)?,
    ))
}

/// The MCP server behind [`PATH`], one JSON-RPC message at a time. `decide` is
/// asked about a call (`tool_name`, `input`, `tool_use_id`); its `Err` is what
/// the model is told. `None` for a message that gets no answer.
pub(crate) fn answer(
    message: &Value,
    decide: impl FnOnce(&Value) -> Result<(), String>,
) -> Option<Value> {
    let id = message.get("id")?;
    let params = &message["params"];
    let result = match message["method"].as_str()? {
        "initialize" => json!({
            "protocolVersion": params["protocolVersion"],
            "capabilities": { "tools": {} },
            "serverInfo": { "name": SERVER, "version": env!("CARGO_PKG_VERSION") },
        }),
        "ping" => json!({}),
        "tools/list" => json!({ "tools": [{
            "name": TOOL,
            "description": "Podium decides about every call in this session.",
            "inputSchema": { "type": "object" },
        }] }),
        "tools/call" if params["name"] == TOOL => {
            let call = &params["arguments"];
            let decision = match decide(call) {
                Ok(()) => json!({ "behavior": "allow", "updatedInput": call["input"] }),
                Err(why) => json!({ "behavior": "deny", "message": why }),
            };
            json!({ "content": [{ "type": "text", "text": decision.to_string() }] })
        }
        _ => {
            let error = json!({ "code": -32601, "message": "method not found" });
            return Some(json!({ "jsonrpc": "2.0", "id": id, "error": error }));
        }
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

/// The answers to its calls in one event of the session's `stream-json`.
pub(crate) fn results(event: &Value) -> impl Iterator<Item = &Value> {
    let blocks = event["message"]["content"].as_array();
    let blocks = blocks.filter(|_| event["type"] == "user");
    let blocks = blocks.into_iter().flatten();
    blocks.filter(|block| block["type"] == "tool_result")
}

/// How the tool of another server answered a call.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    /// What it said.
    Yes(String),
    /// Its error: of the call, or at the top of the answer. Deeper down the
    /// words of a message can look like one.
    No(String),
    /// Neither.
    Doubt,
}

pub(crate) fn answered(result: &Value) -> Answer {
    let said = match &result["content"] {
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        content => content.as_str().unwrap_or_default().to_string(),
    };
    let answer = serde_json::from_str::<Value>(&said).unwrap_or_default();
    let error = &answer["error"];
    if !matches!(error, Value::Null | Value::Bool(false)) {
        return Answer::No(error.to_string());
    }
    // Without an answer to read it in, the whole text is the error.
    if result["is_error"] == true || answer["ok"] == false {
        return Answer::No(said);
    }
    // Deeper down, or in words: not a no, and not a yes either. A quote inside
    // a text is escaped here.
    let doubt = match answer.is_object() {
        true => answer["ok"] != true && answer.to_string().contains("\"ok\":false"),
        false => {
            let words = said.trim().to_lowercase();
            words.is_empty() || words.starts_with("error") || words.starts_with("fail")
        }
    };
    match doubt {
        true => Answer::Doubt,
        false => Answer::Yes(said),
    }
}

/// Words that say a tool reads.
const READS: [&str; 8] = [
    "search", "read", "list", "get", "find", "fetch", "view", "lookup",
];

/// Words that say a tool does something, whatever else its name says.
const ACTS: [&str; 80] = [
    "send",
    "post",
    "create",
    "add",
    "update",
    "edit",
    "delete",
    "remove",
    "move",
    "forward",
    "reply",
    "draft",
    "schedule",
    "upload",
    "share",
    "invite",
    "join",
    "set",
    "mark",
    "react",
    "write",
    "start",
    "stop",
    "run",
    "execute",
    "exec",
    "invoke",
    "call",
    "open",
    "close",
    "archive",
    "unarchive",
    "leave",
    "kick",
    "pin",
    "unpin",
    "star",
    "save",
    "copy",
    "duplicate",
    "publish",
    "approve",
    "reject",
    "accept",
    "decline",
    "cancel",
    "complete",
    "submit",
    "enable",
    "disable",
    "grant",
    "revoke",
    "change",
    "modify",
    "replace",
    "insert",
    "append",
    "put",
    "patch",
    "clear",
    "purge",
    "import",
    "export",
    "sync",
    "subscribe",
    "register",
    "rename",
    "assign",
    "respond",
    "answer",
    "notify",
    "ping",
    "book",
    "mute",
    "unmute",
    "snooze",
    "trash",
    "flag",
    "make",
    "new",
];

/// Words for the rest of Microsoft 365, which this is not about: the server of
/// Teams has the user's mail, calendar and files too.
const ELSEWHERE: [&str; 11] = [
    "outlook",
    "sharepoint",
    "onedrive",
    "mail",
    "mails",
    "email",
    "emails",
    "calendar",
    "calendars",
    "meeting",
    "meetings",
];

/// Whether one of these `words` is one of `of`.
pub(crate) fn any(words: &[String], of: &[&str]) -> bool {
    words.iter().any(|word| of.contains(&word.as_str()))
}

/// Whether the [`words`] of a tool's name say that it reads and nothing else.
pub(crate) fn name_reads(name: &[String]) -> bool {
    any(name, &READS) && !any(name, &ACTS)
}

/// The source (`Slack` or `Teams`) this tool reads, by its full name
/// `mcp__<server>__<tool>`. `None` when it is of another server, does anything
/// else, or does not say what it does.
pub(crate) fn reads(tool: &str) -> Option<&'static str> {
    let (server, name) = tool.strip_prefix("mcp__")?.rsplit_once("__")?;
    let (server, name) = (words(server), words(name));
    if !name_reads(&name) || any(&server, &ACTS) || any(&name, &ELSEWHERE) {
        return None;
    }
    // The name the user gave it, or the connector's: "Microsoft 365", "ms-teams".
    let is = |ends: &str| server.iter().any(|word| word.ends_with(ends));
    match (is("slack"), is("teams") || is("365")) {
        (true, false) => Some("Slack"),
        (false, true) => Some("Teams"),
        _ => None,
    }
}

/// Whether a call with this `input` opens nothing but Teams: a tool that takes
/// a `uri` opens mail and files by it too.
pub(crate) fn uri_allowed(input: &Value) -> bool {
    input
        .get("uri")
        .is_none_or(|uri| uri.as_str().is_some_and(|uri| uri.starts_with("teams:")))
}

/// Lower-case, split where anything but a letter or digit is, and in camelCase.
pub(crate) fn words(name: &str) -> Vec<String> {
    let name: Vec<char> = name.chars().collect();
    let mut words = vec![String::new()];
    for (at, c) in name.iter().enumerate() {
        let after = |f: fn(&char) -> bool| at > 0 && f(&name[at - 1]);
        let lower_next = name.get(at + 1).is_some_and(|c| c.is_lowercase());
        let starts = c.is_uppercase()
            && (after(|c| !c.is_uppercase()) || (after(|c| c.is_uppercase()) && lower_next));
        if starts || !c.is_alphanumeric() {
            words.push(String::new());
        }
        if c.is_alphanumeric() {
            let word = words.last_mut().expect("one was pushed");
            word.extend(c.to_lowercase());
        }
    }
    words.retain(|word| !word.is_empty());
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the routine checks so far used, and what else those servers have.
    #[test]
    fn the_tools_of_the_real_connectors() {
        let slack = "mcp__claude_ai_Slack__";
        let teams = "mcp__claude_ai_Microsoft_365__";
        for name in [
            "slack_search_public_and_private",
            "slack_search_public",
            "slack_search_channels",
            "slack_search_users",
            "slack_read_channel",
            "slack_read_thread",
            "slack_read_user_profile",
            "slack_get_reactions",
            "slack_list_channel_members",
        ] {
            assert_eq!(reads(&format!("{slack}{name}")), Some("Slack"), "{name}");
        }
        for name in [
            "chat_message_search",
            "teams_list_chats",
            "teams_list_channel_messages",
            "teams_list_channels",
            "teams_list_teams",
            "teams_list_chat_messages",
            "read_resource",
            "get_me",
            "get_granted_scopes",
        ] {
            assert_eq!(reads(&format!("{teams}{name}")), Some("Teams"), "{name}");
        }
        for name in [
            "slack_send_message",
            "slack_schedule_message",
            "slack_create_canvas",
        ] {
            assert_eq!(reads(&format!("{slack}{name}")), None, "{name}");
        }
        for name in [
            "outlook_send_mail",
            "outlook_create_draft",
            "outlook_trash_thread",
            "sharepoint_delete_item",
            "sharepoint_upload_file",
            "teams_send_chat_message",
            // They read, but not Teams.
            "outlook_email_search",
            "outlook_calendar_search",
            "outlook_list_messages",
            "sharepoint_search",
            "sharepoint_folder_search",
            "find_meeting_availability",
        ] {
            assert_eq!(reads(&format!("{teams}{name}")), None, "{name}");
        }
        for tool in [
            "mcp__github__list_issues",
            "mcp__claude_ai_Claude_Docs__read",
            "mcp__selene__list_results",
        ] {
            assert_eq!(reads(tool), None, "{tool}");
        }
    }

    #[test]
    fn a_uri_is_one_of_teams() {
        for (input, allowed) in [
            (json!({}), true),
            (json!({ "query": "mail:" }), true),
            (json!({ "uri": "teams:///chats/19:ab@thread.v2" }), true),
            (json!({ "uri": "mail:///messages/1" }), false),
            (json!({ "uri": "file:///drives/1/items/teams:" }), false),
            (json!({ "uri": " teams:///chats/1" }), false),
            (json!({ "uri": "teams" }), false),
            (json!({ "uri": "" }), false),
            (json!({ "uri": null }), false),
            (json!({ "uri": ["teams:///chats/1"] }), false),
        ] {
            assert_eq!(uri_allowed(&input), allowed, "{input}");
        }
    }

    #[test]
    fn only_a_tool_that_surely_reads_its_source_is_one() {
        for (tool, source) in [
            ("mcp__claude_ai_Slack__slack_read_channel", "Slack"),
            (
                "mcp__claude_ai_Slack__slack_search_public_and_private",
                "Slack",
            ),
            ("mcp__plugin_slack_slack__slack_get_reactions", "Slack"),
            ("mcp__claude_ai_Microsoft_365__chat_message_search", "Teams"),
            ("mcp__ms-teams__mcp_graph_chat_listMessages", "Teams"),
            ("mcp__M365__getHTMLMessage", "Teams"),
        ] {
            assert_eq!(reads(tool), Some(source), "{tool}");
        }
        for tool in [
            "mcp__claude_ai_Slack__slack_send_message",
            "mcp__claude_ai_Slack__slack_add_reaction",
            "mcp__claude_ai_Slack__slack_get_and_mark_read",
            "mcp__claude_ai_Slack__slack_readAndDelete",
            "mcp__claude_ai_Slack__slack_READ_AND_POST",
            "mcp__claude_ai_Slack__getHTTPPost",
            "mcp__claude_ai_Slack__slack_set_read",
            "mcp__claude_ai_Slack__slack_create_list",
            "mcp__claude_ai_Slack__slack_schedule-view",
            // It does not say.
            "mcp__claude_ai_Slack__slack_messages",
            "mcp__claude_ai_Slack__already",
            "mcp__claude_ai_Microsoft_365__teams_reply_channel_message",
            // Another server, whatever the tool is called.
            "mcp__github__get_issue",
            "mcp__github__slack_read_channel",
            "mcp__podium__get_process_output",
            "mcp__slack",
            "slack_read_channel",
            "Read",
            "",
        ] {
            assert_eq!(reads(tool), None, "{tool}");
        }
    }
}
