//! The `podium todo-title` and `podium scratchpad-create` subcommands: small
//! one-shot MCP calls for statuslines and hooks, over the same `server.json`
//! discovery as `podium mcp-bridge` (see [`super::bridge::OneShotClient`]).

use std::path::PathBuf;

use serde_json::{json, Value};

use super::bridge::OneShotClient;

/// A parsed CLI subcommand.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    /// Print the title of the to-do assigned to this agent process.
    TodoTitle { process_id: String },
    /// Create a scratchpad titled `title`, body from stdin.
    ScratchpadCreate { project_id: String, title: String },
}

/// Parse `args` (after the binary name; `args[0]` is the subcommand).
/// `env` looks up `PODIUM_PROCESS_ID` / `PODIUM_PROJECT_ID` defaults.
pub fn parse(args: &[String], env: impl Fn(&str) -> Option<String>) -> Result<Command, String> {
    let (sub, rest) = args.split_first().ok_or("missing subcommand")?;
    let mut flags = rest.iter();
    let mut process_id = None;
    let mut project_id = None;
    let mut title = None;
    while let Some(flag) = flags.next() {
        let slot = match (sub.as_str(), flag.as_str()) {
            ("todo-title", "--process-id") => &mut process_id,
            ("scratchpad-create", "--project") => &mut project_id,
            ("scratchpad-create", "--title") => &mut title,
            _ => return Err(format!("unknown argument: {flag}")),
        };
        *slot = Some(flags.next().ok_or(format!("{flag} needs a value"))?.clone());
    }
    match sub.as_str() {
        "todo-title" => Ok(Command::TodoTitle {
            process_id: process_id
                .or_else(|| env("PODIUM_PROCESS_ID"))
                .ok_or("no --process-id and PODIUM_PROCESS_ID is not set")?,
        }),
        "scratchpad-create" => Ok(Command::ScratchpadCreate {
            project_id: project_id
                .or_else(|| env("PODIUM_PROJECT_ID"))
                .ok_or("no --project and PODIUM_PROJECT_ID is not set")?,
            title: title.ok_or("--title is required")?,
        }),
        other => Err(format!("unknown subcommand: {other}")),
    }
}

/// Title of the first open to-do assigned to `process_id`, or `None` when
/// there is none or Podium is unreachable (a statusline shows nothing then).
pub async fn todo_title(server_json: PathBuf, process_id: &str) -> Option<String> {
    let mut client = OneShotClient::connect(server_json).await.ok()?;
    let title = assigned_todo_title(&mut client, process_id).await;
    client.close().await;
    title
}

async fn assigned_todo_title(client: &mut OneShotClient, process_id: &str) -> Option<String> {
    let process = client
        .call_tool("get_process_status", json!({ "process_id": process_id }))
        .await
        .ok()?;
    let todos = client
        .call_tool(
            "list_todos",
            json!({ "project_id": process["projectId"].as_str()? }),
        )
        .await
        .ok()?;
    todos
        .as_array()?
        .iter()
        .find(|t| t["done"] == false && t["assignedAgent"]["processId"] == process_id)
        .and_then(|t| t["text"].as_str())
        .map(str::to_string)
}

/// Create a scratchpad whose first line is `# title` followed by `body`
/// (scratchpad titles come from the first line). Returns its id.
pub async fn scratchpad_create(
    server_json: PathBuf,
    project_id: &str,
    title: &str,
    body: &str,
) -> Result<String, String> {
    let mut client = OneShotClient::connect(server_json).await?;
    let result = create_and_fill(&mut client, project_id, title, body).await;
    client.close().await;
    result
}

async fn create_and_fill(
    client: &mut OneShotClient,
    project_id: &str,
    title: &str,
    body: &str,
) -> Result<String, String> {
    let created = client
        .call_tool("create_scratchpad", json!({ "project_id": project_id }))
        .await?;
    let id = field(&created, "id")?;
    client
        .call_tool(
            "update_scratchpad",
            json!({
                "project_id": project_id,
                "id": id,
                "content": format!("# {title}\n\n{body}"),
                "expected_updated_at": field(&created, "updatedAt")?,
            }),
        )
        .await?;
    Ok(id.to_string())
}

fn field<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("unexpected create_scratchpad result: no {key}"))
}

#[cfg(test)]
mod tests {
    use super::{parse, Command};

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn env(key: &str) -> Option<String> {
        match key {
            "PODIUM_PROCESS_ID" => Some("env-process".to_string()),
            "PODIUM_PROJECT_ID" => Some("env-project".to_string()),
            _ => None,
        }
    }

    #[test]
    fn todo_title_takes_the_flag_over_the_env() {
        assert_eq!(
            parse(&args(&["todo-title", "--process-id", "p1"]), env),
            Ok(Command::TodoTitle {
                process_id: "p1".to_string()
            })
        );
        assert_eq!(
            parse(&args(&["todo-title"]), env),
            Ok(Command::TodoTitle {
                process_id: "env-process".to_string()
            })
        );
        assert!(parse(&args(&["todo-title"]), |_| None).is_err());
    }

    #[test]
    fn scratchpad_create_needs_a_title_and_a_project() {
        assert_eq!(
            parse(
                &args(&["scratchpad-create", "--title", "Notes", "--project", "x"]),
                env
            ),
            Ok(Command::ScratchpadCreate {
                project_id: "x".to_string(),
                title: "Notes".to_string(),
            })
        );
        assert_eq!(
            parse(&args(&["scratchpad-create", "--title", "Notes"]), env),
            Ok(Command::ScratchpadCreate {
                project_id: "env-project".to_string(),
                title: "Notes".to_string(),
            })
        );
        assert!(parse(&args(&["scratchpad-create", "--project", "x"]), env).is_err());
        assert!(parse(&args(&["scratchpad-create", "--title", "Notes"]), |_| None).is_err());
    }

    #[test]
    fn rejects_unknown_or_incomplete_flags() {
        assert!(parse(&args(&["todo-title", "--title", "x"]), env).is_err());
        assert!(parse(&args(&["todo-title", "--process-id"]), env).is_err());
        assert!(parse(&args(&["nope"]), env).is_err());
    }
}
