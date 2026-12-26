//! The data folder of Podium 3.6 opened by this version: every setting that
//! still exists is kept, the assistant's memory becomes rules, and the files
//! of the parts that are gone stay on disk as they were.

use podium_core::assistant::AutonomyMode;
use podium_core::{AssistantConfig, MergeMode, Orchestrator};

/// `agents.json` as 3.6 writes it, with no setting on its default.
const SETTINGS: &str = r#"{
  "mergeMode": "project-overrides",
  "defaultAdapter": "auggie",
  "overrides": {
    "claude-code": { "command": "claude-next", "defaultArgs": ["--verbose"] }
  },
  "suggestWorktree": false,
  "rememberSessions": true,
  "removeExitedAgentsAfterMinutes": 30,
  "assistant": {
    "autonomy": "propose-all",
    "enabled": false,
    "proactive": false,
    "pollIntervalMinutes": 60,
    "pollSlack": false,
    "pollTeams": true
  },
  "issues": {
    "setups": [
      {
        "id": "s1",
        "name": "Work",
        "provider": "gitlab",
        "url": "https://git.example.test"
      }
    ],
    "projects": { "/fake/webshop": "s1" }
  }
}"#;

const TRANSCRIPT: &str = r#"{
  "sessionId": "0b9f1c2e-0000-4000-8000-000000000001",
  "transcript": [
    { "role": "user", "text": "Which to-dos are open?", "at": "2026-01-01T10:00:00Z" }
  ]
}"#;

const RESPONSES: &str = r#"[
  {
    "id": "6d3f6a52-0000-4000-8000-000000000002",
    "kind": "needsYou",
    "text": "CSV or XLSX for the export?",
    "project": "Webshop",
    "agent": "Export",
    "agentColor": null,
    "todo": null,
    "source": null,
    "processId": null,
    "todoId": null,
    "createdAt": "2026-01-01T10:00:00Z"
  }
]"#;

#[test]
fn a_data_folder_of_3_6_keeps_its_settings_and_its_memory() {
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str| dir.path().join(name);
    std::fs::write(file("agents.json"), SETTINGS).unwrap();
    std::fs::write(file("assistant.json"), TRANSCRIPT).unwrap();
    std::fs::write(file("assistant-responses.json"), RESPONSES).unwrap();
    std::fs::write(
        file("assistant-memory.md"),
        "- Never push on Fridays\n- Sam prefers short messages\n",
    )
    .unwrap();

    let orch = Orchestrator::new();
    orch.set_agent_settings_path(file("agents.json"));
    orch.configure_assistant(AssistantConfig {
        data_dir: Some(dir.path().to_path_buf()),
        ..AssistantConfig::default()
    });

    let settings = orch.agent_settings();
    assert_eq!(settings.merge_mode, MergeMode::ProjectOverrides);
    assert_eq!(settings.default_adapter.as_deref(), Some("auggie"));
    let claude = settings.override_for("claude-code").unwrap();
    assert_eq!(claude.command.as_deref(), Some("claude-next"));
    assert_eq!(claude.default_args, ["--verbose"]);
    assert!(!settings.suggest_worktree);
    assert!(settings.remember_sessions);
    assert_eq!(settings.remove_exited_agents_after_minutes, 30);
    assert_eq!(settings.assistant.autonomy, AutonomyMode::ProposeAll);
    assert!(!settings.assistant.enabled);
    // 3.6's "Let the assistant speak first" is another switch: the alerts stay on.
    let assistant = serde_json::to_value(&settings.assistant).unwrap();
    assert_eq!(assistant["desktopNotifications"], true, "{assistant}");
    assert!(assistant.get("proactive").is_none(), "{assistant}");
    assert_eq!(settings.assistant.poll_interval_minutes, 60);
    assert_eq!(settings.issues.setups[0].name, "Work");
    assert_eq!(settings.issues.projects.len(), 1);

    let rules: Vec<String> = orch
        .rules()
        .list()
        .rules
        .into_iter()
        .map(|r| r.text)
        .collect();
    assert_eq!(
        rules,
        ["Never push on Fridays", "Sam prefers short messages"]
    );

    // A save writes the settings file only.
    orch.set_assistant_enabled(true).unwrap();
    assert!(orch.agent_settings().remember_sessions);
    let raw = |name: &str| std::fs::read_to_string(file(name)).unwrap();
    assert_eq!(raw("assistant.json"), TRANSCRIPT);
    assert_eq!(raw("assistant-responses.json"), RESPONSES);
}
