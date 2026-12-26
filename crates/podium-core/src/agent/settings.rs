//! Global, cross-project agent configuration, persisted as one JSON file in
//! the app data dir.
//!
//! Where `podium.yml` sets per-project agent args, this store holds the
//! **global** defaults the user manages from Settings → Agents: a per-adapter
//! command override + default CLI arguments, plus how those defaults combine
//! with a project's `agents.extra_args` ([`MergeMode`]). It is applied
//! server-side in [`crate::Orchestrator::spawn_agent`], so every caller (the
//! UI and agents spawning over MCP) gets the same treatment.
//!
//! Writes are atomic (temp file + rename); a missing file is
//! treated as defaults, a corrupt one is kept as `agents.json.bad`. Until [`AgentSettingsStore::set_path`] is called the
//! store is in-memory only (tests, or a data dir that failed to resolve).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::assistant::{AssistantPolling, AssistantSettings, AutonomyMode};
use crate::error::{CoreError, CoreResult};
use crate::trust::Colleague;

const LOCK_POISONED: &str = "agent settings store lock poisoned";

/// How long an exited agent stays in the list before the sweep in
/// [`crate::agent::cleanup`] removes it, unless the user picks another value.
pub const DEFAULT_REMOVE_EXITED_AGENTS_AFTER_MINUTES: u32 = 5;
/// The longest delay accepted (a day). Anything longer is better served by
/// `0` (never): the point of the setting is a tidy list.
pub const MAX_REMOVE_EXITED_AGENTS_AFTER_MINUTES: u32 = 24 * 60;

/// How global default args combine with a project's `agents.extra_args`.
/// Serialized kebab-case to match the `RestartPolicy` convention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MergeMode {
    /// Global defaults first, then the project's args (project can override).
    #[default]
    Merge,
    /// Use the project's args when it has any; otherwise the global defaults.
    ProjectOverrides,
    /// Use the global defaults when set; otherwise the project's args.
    GlobalOverrides,
}

/// Per-adapter global overrides.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdapterOverride {
    /// Replacement command/binary; `None` = the adapter's built-in one.
    #[serde(default)]
    pub command: Option<String>,
    /// Default CLI arguments, combined with project args per [`MergeMode`].
    #[serde(default)]
    pub default_args: Vec<String>,
}

/// The whole persisted document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSettings {
    #[serde(default)]
    pub merge_mode: MergeMode,
    /// The adapter a bare spawn uses across all projects, unless the project
    /// pins its own in `podium.yml`. `None` = fall back to the built-in
    /// default. Set from Settings → Agents.
    #[serde(default)]
    pub default_adapter: Option<String>,
    /// Overrides keyed by adapter id (e.g. `"claude-code"`).
    #[serde(default)]
    pub overrides: BTreeMap<String, AdapterOverride>,
    /// Whether agents are told to offer an isolated git worktree before
    /// their first code change. Defaults to on (also for a legacy
    /// `agents.json` written before this field existed).
    #[serde(default = "default_true")]
    pub suggest_worktree: bool,
    /// Whether a running agent's Claude Code session id is captured on app
    /// quit and resumed (`--resume`) the next time its project is opened.
    /// Defaults off — unlike `suggest_worktree` this reads outside Podium's
    /// own data dir and auto-launches processes at startup, so it is opt-in.
    #[serde(default)]
    pub remember_sessions: bool,
    /// Minutes after which an exited agent is removed from the list
    /// automatically, counted from its latest exit; `0` = never. Missing
    /// (a file written before this field existed) is the default, 5.
    #[serde(default = "default_remove_exited_after")]
    pub remove_exited_agents_after_minutes: u32,
    /// The personal assistant's preferences. It is not an adapter-driven
    /// agent, but it is the same kind of global, cross-project setting, so it
    /// shares this document rather than adding a second one-field file.
    #[serde(default)]
    pub assistant: AssistantSettings,
    /// Issues-section preferences (shared document, like `assistant`).
    #[serde(default)]
    pub issues: IssueSettings,
}

/// Settings for the sidebar's Issues section.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueSettings {
    /// The GitHub/GitLab setups the user configured. Tokens live in the OS
    /// keychain (keyed by setup id), never here.
    #[serde(default)]
    pub setups: Vec<crate::issues::IssueSetup>,
    /// Per-project pick (project root → setup id). Absent = match the
    /// remote's host automatically.
    #[serde(default)]
    pub projects: BTreeMap<PathBuf, String>,
}

fn default_true() -> bool {
    true
}

fn default_remove_exited_after() -> u32 {
    DEFAULT_REMOVE_EXITED_AGENTS_AFTER_MINUTES
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            merge_mode: MergeMode::default(),
            default_adapter: None,
            overrides: BTreeMap::new(),
            suggest_worktree: true,
            remember_sessions: false,
            remove_exited_agents_after_minutes: DEFAULT_REMOVE_EXITED_AGENTS_AFTER_MINUTES,
            assistant: AssistantSettings::default(),
            issues: IssueSettings::default(),
        }
    }
}

impl AgentSettings {
    /// How long an exited agent is kept before it is removed, or `None` for
    /// never. A hand-edited file past the maximum is held to it.
    pub fn remove_exited_agents_after(
        &self,
        minute: std::time::Duration,
    ) -> Option<std::time::Duration> {
        let minutes = self
            .remove_exited_agents_after_minutes
            .min(MAX_REMOVE_EXITED_AGENTS_AFTER_MINUTES);
        (minutes > 0).then(|| minute.saturating_mul(minutes))
    }

    /// The override configured for `adapter_id`, if any.
    pub fn override_for(&self, adapter_id: &str) -> Option<&AdapterOverride> {
        self.overrides.get(adapter_id)
    }
}

/// Combine global default args with a project's args per `mode`.
pub fn merge_args(mode: MergeMode, global: &[String], project: &[String]) -> Vec<String> {
    match mode {
        MergeMode::Merge => global.iter().chain(project).cloned().collect(),
        MergeMode::ProjectOverrides => {
            if project.is_empty() {
                global.to_vec()
            } else {
                project.to_vec()
            }
        }
        MergeMode::GlobalOverrides => {
            if global.is_empty() {
                project.to_vec()
            } else {
                global.to_vec()
            }
        }
    }
}

struct Inner {
    path: Option<PathBuf>,
    settings: AgentSettings,
}

/// Thread-safe global agent settings shared by the orchestrator's public API.
pub(crate) struct AgentSettingsStore {
    inner: Mutex<Inner>,
}

impl AgentSettingsStore {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                path: None,
                settings: AgentSettings::default(),
            }),
        }
    }

    /// Point the store at its backing file and load whatever is there. Any
    /// in-memory settings accumulated before this call are replaced, except
    /// that something was [lost](Self::lost). `false` when the file could not
    /// be read: it is kept as `.bad`.
    pub fn set_path(&self, path: PathBuf) -> bool {
        crate::agent::make_private(&path);
        crate::agent::make_private(&path.with_extension("json.bad"));
        let loaded = load(&path);
        let readable = loaded.is_ok();
        let (path, mut settings) = match loaded {
            Ok(settings) => (Some(path), settings),
            Err(left) => {
                tracing::warn!("the settings file is unreadable, starting fresh");
                // Else memory only, so the file survives.
                let kept = std::fs::rename(&path, path.with_extension("json.bad"));
                let mut settings = AgentSettings::default();
                settings.assistant.enabled = was_enabled(&left);
                settings.assistant.lost_at = Some(chrono::Utc::now());
                (kept.is_ok().then_some(path), settings)
            }
        };
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        let lost_at = inner.settings.assistant.lost_at;
        let stored = settings.assistant.lost_at;
        settings.assistant.lost_at = lost_at.max(stored);
        inner.path = path;
        inner.settings = settings;
        if !readable || lost_at > stored {
            save_or_warn(&inner);
        }
        readable
    }

    /// Podium's jobs were unreadable just now, see
    /// [`AssistantSettings::lost_at`](crate::assistant::AssistantSettings).
    pub fn lost(&self) {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        inner.settings.assistant.lost_at = Some(chrono::Utc::now());
        save_or_warn(&inner);
    }

    /// A clone of the current settings.
    pub fn get(&self) -> AgentSettings {
        self.inner.lock().expect(LOCK_POISONED).settings.clone()
    }

    /// Set the merge mode; returns the updated settings.
    pub fn set_merge_mode(&self, mode: MergeMode) -> CoreResult<AgentSettings> {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        inner.settings.merge_mode = mode;
        save(&inner)?;
        Ok(inner.settings.clone())
    }

    /// Set whether agents should offer a worktree before modifying code;
    /// returns the updated settings.
    pub fn set_suggest_worktree(&self, enabled: bool) -> CoreResult<AgentSettings> {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        inner.settings.suggest_worktree = enabled;
        save(&inner)?;
        Ok(inner.settings.clone())
    }

    /// Toggle whether agent sessions are remembered across app restarts.
    pub fn set_remember_sessions(&self, enabled: bool) -> CoreResult<AgentSettings> {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        inner.settings.remember_sessions = enabled;
        save(&inner)?;
        Ok(inner.settings.clone())
    }

    /// Set how many minutes an exited agent stays before it is removed
    /// (`0` = never); returns the updated settings. Over
    /// [`MAX_REMOVE_EXITED_AGENTS_AFTER_MINUTES`] is refused.
    pub fn set_remove_exited_agents_after(&self, minutes: u32) -> CoreResult<AgentSettings> {
        if minutes > MAX_REMOVE_EXITED_AGENTS_AFTER_MINUTES {
            return Err(CoreError::InvalidInput(format!(
                "remove exited agents after at most {MAX_REMOVE_EXITED_AGENTS_AFTER_MINUTES} minutes (0 = never)"
            )));
        }
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        inner.settings.remove_exited_agents_after_minutes = minutes;
        save(&inner)?;
        Ok(inner.settings.clone())
    }

    /// Replace the Issues settings; returns the updated settings.
    pub fn set_issues(&self, issues: IssueSettings) -> CoreResult<AgentSettings> {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        inner.settings.issues = issues;
        save(&inner)?;
        Ok(inner.settings.clone())
    }

    /// Set the assistant's autonomy mode; returns the updated settings.
    pub fn set_assistant_autonomy(&self, mode: AutonomyMode) -> CoreResult<AgentSettings> {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        inner.settings.assistant.autonomy = mode;
        save(&inner)?;
        Ok(inner.settings.clone())
    }

    /// Turn the personal assistant on or off; returns the updated settings.
    pub fn set_assistant_enabled(&self, enabled: bool) -> CoreResult<AgentSettings> {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        inner.settings.assistant.enabled = enabled;
        save(&inner)?;
        Ok(inner.settings.clone())
    }

    /// Turn desktop notifications on or off; returns the updated
    /// settings.
    pub fn set_desktop_notifications(&self, enabled: bool) -> CoreResult<AgentSettings> {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        inner.settings.assistant.desktop_notifications = enabled;
        save(&inner)?;
        Ok(inner.settings.clone())
    }

    /// Set the assistant's external-sweep settings (interval in minutes, 0 =
    /// off; what it looks at); returns the updated settings.
    pub fn set_assistant_polling(&self, polling: AssistantPolling) -> CoreResult<AgentSettings> {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        inner.settings.assistant.poll_interval_minutes = polling.interval_minutes;
        inner.settings.assistant.sweep_scope = polling.scope;
        save(&inner)?;
        Ok(inner.settings.clone())
    }

    /// Change the list of trusted colleagues. A change that cannot be saved is
    /// not made: someone taken off would be back after a restart.
    pub fn edit_colleagues(&self, change: impl FnOnce(&mut Vec<Colleague>)) -> CoreResult<()> {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        let before = inner.settings.assistant.colleagues.clone();
        change(&mut inner.settings.assistant.colleagues);
        save(&inner).inspect_err(|_| inner.settings.assistant.colleagues = before)
    }

    /// What a trusted colleague reads when an agent starts. A change that
    /// cannot be saved is not made.
    pub fn set_on_it_text(&self, text: String) -> CoreResult<()> {
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        let before = std::mem::replace(&mut inner.settings.assistant.on_it_text, text);
        save(&inner).inspect_err(|_| inner.settings.assistant.on_it_text = before)
    }

    /// Set (or clear) the global default adapter; returns the updated settings.
    /// A blank id clears it (back to the built-in default).
    pub fn set_default_adapter(&self, adapter_id: Option<String>) -> CoreResult<AgentSettings> {
        let adapter_id = adapter_id
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty());
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        inner.settings.default_adapter = adapter_id;
        save(&inner)?;
        Ok(inner.settings.clone())
    }

    /// Set (or clear) one adapter's override; returns the updated settings.
    /// The command and each arg are trimmed and empties dropped; an override
    /// left with no command and no args is removed so the file stays tidy.
    pub fn set_override(
        &self,
        adapter_id: &str,
        command: Option<String>,
        default_args: Vec<String>,
    ) -> CoreResult<AgentSettings> {
        let command = command
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty());
        let default_args: Vec<String> = default_args
            .into_iter()
            .map(|a| a.trim().to_string())
            .filter(|a| !a.is_empty())
            .collect();
        let mut inner = self.inner.lock().expect(LOCK_POISONED);
        if command.is_none() && default_args.is_empty() {
            inner.settings.overrides.remove(adapter_id);
        } else {
            inner.settings.overrides.insert(
                adapter_id.to_string(),
                AdapterOverride {
                    command,
                    default_args,
                },
            );
        }
        save(&inner)?;
        Ok(inner.settings.clone())
    }
}

/// Read the settings from disk; without a file those are the defaults. `Err`
/// with what is left of a broken one.
fn load(path: &Path) -> Result<AgentSettings, String> {
    match std::fs::read(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(AgentSettings::default()),
        Err(_) => Err(String::new()),
        Ok(raw) => {
            serde_json::from_slice(&raw).map_err(|_| String::from_utf8_lossy(&raw).into_owned())
        }
    }
}

/// Whether the assistant was on, by what is left of the settings file. Off
/// when that does not say. As text when it is no JSON any more, for a file cut
/// off halfway: a quoted key cannot stand inside a value, where its quotes are
/// escaped.
fn was_enabled(left: &str) -> bool {
    if let Ok(json) = serde_json::from_str::<serde_json::Value>(left) {
        return json["assistant"]["enabled"] == true;
    }
    let found = left
        .split_once("\"assistant\"")
        .and_then(|(_, rest)| rest.split_once("\"enabled\""));
    found.is_some_and(|(between, value)| {
        let value = value.trim_start().strip_prefix(':').unwrap_or_default();
        // Not that of an entry in one of the sweep's lists.
        between.matches('{').count() == 1 && value.trim_start().starts_with("true")
    })
}

fn save_or_warn(inner: &Inner) {
    if let Err(e) = save(inner) {
        tracing::warn!("the settings could not be saved: {e}");
    }
}

/// Atomically persist the settings: write a temp file, then rename it over the
/// old one so a crash mid-write can never leave a torn file. A store without a
/// path (in-memory) is a no-op.
fn save(inner: &Inner) -> CoreResult<()> {
    let Some(path) = &inner.path else {
        return Ok(());
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let json = serde_json::to_string_pretty(&inner.settings)
        .map_err(|e| CoreError::InvalidInput(format!("failed to encode agent settings: {e}")))?;
    let tmp = path.with_extension("json.tmp");
    crate::agent::write_private(&tmp, &json)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistant::{SweepScope, SweepScopeEntry};

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn merge_concatenates_global_then_project() {
        let global = args(&["--model", "opus"]);
        let project = args(&["--verbose"]);
        assert_eq!(
            merge_args(MergeMode::Merge, &global, &project),
            args(&["--model", "opus", "--verbose"])
        );
    }

    #[test]
    fn project_overrides_uses_project_when_present_else_global() {
        let global = args(&["--model", "opus"]);
        assert_eq!(
            merge_args(MergeMode::ProjectOverrides, &global, &args(&["--verbose"])),
            args(&["--verbose"])
        );
        assert_eq!(
            merge_args(MergeMode::ProjectOverrides, &global, &[]),
            global
        );
    }

    #[test]
    fn global_overrides_uses_global_when_present_else_project() {
        let project = args(&["--verbose"]);
        assert_eq!(
            merge_args(
                MergeMode::GlobalOverrides,
                &args(&["--model", "opus"]),
                &project
            ),
            args(&["--model", "opus"])
        );
        assert_eq!(
            merge_args(MergeMode::GlobalOverrides, &[], &project),
            project
        );
    }

    #[test]
    fn settings_json_round_trips() {
        let mut settings = AgentSettings {
            merge_mode: MergeMode::ProjectOverrides,
            ..Default::default()
        };
        settings.overrides.insert(
            "claude-code".to_string(),
            AdapterOverride {
                command: Some("claude".to_string()),
                default_args: args(&["--model", "opus"]),
            },
        );
        let json = serde_json::to_string(&settings).unwrap();
        // Enum values are kebab-case on the wire.
        assert!(json.contains("project-overrides"), "json: {json}");
        let back: AgentSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back, settings);
    }

    #[test]
    fn set_override_trims_and_drops_empty() {
        let store = AgentSettingsStore::new();
        let updated = store
            .set_override(
                "claude-code",
                Some("  claude  ".to_string()),
                args(&["  --model  ", "opus", "  "]),
            )
            .unwrap();
        let ov = updated.override_for("claude-code").unwrap();
        assert_eq!(ov.command.as_deref(), Some("claude"));
        assert_eq!(ov.default_args, args(&["--model", "opus"]));

        // An empty command + no args removes the override entirely.
        let cleared = store
            .set_override("claude-code", Some("   ".to_string()), vec![])
            .unwrap();
        assert!(cleared.override_for("claude-code").is_none());
    }

    #[test]
    fn set_default_adapter_trims_and_clears() {
        let store = AgentSettingsStore::new();
        let updated = store
            .set_default_adapter(Some("  auggie  ".to_string()))
            .unwrap();
        assert_eq!(updated.default_adapter.as_deref(), Some("auggie"));

        // Blank / None clears it back to the built-in default.
        let cleared = store.set_default_adapter(Some("  ".to_string())).unwrap();
        assert_eq!(cleared.default_adapter, None);
        let cleared = store.set_default_adapter(None).unwrap();
        assert_eq!(cleared.default_adapter, None);
    }

    #[test]
    fn persists_across_reload() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("agents.json");

        let store = AgentSettingsStore::new();
        store.set_path(file.clone());
        store.set_merge_mode(MergeMode::GlobalOverrides).unwrap();
        store
            .set_default_adapter(Some("auggie".to_string()))
            .unwrap();
        store
            .set_override("claude-code", None, args(&["--permission-mode", "plan"]))
            .unwrap();

        let reloaded = AgentSettingsStore::new();
        reloaded.set_path(file);
        let settings = reloaded.get();
        assert_eq!(settings.merge_mode, MergeMode::GlobalOverrides);
        assert_eq!(settings.default_adapter.as_deref(), Some("auggie"));
        assert_eq!(
            settings.override_for("claude-code").unwrap().default_args,
            args(&["--permission-mode", "plan"])
        );
    }

    #[test]
    fn issue_settings_default_empty_and_persist() {
        let legacy: AgentSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.issues, IssueSettings::default());
        let store = AgentSettingsStore::new();
        let mut issues = IssueSettings::default();
        issues.setups.push(crate::issues::IssueSetup {
            id: "s1".into(),
            name: "Work GitLab".into(),
            provider: crate::issues::IssueProvider::Gitlab,
            url: "http://git.example.test".into(),
            account: None,
        });
        issues
            .projects
            .insert(PathBuf::from("/work/widgets"), "s1".into());
        let updated = store.set_issues(issues.clone()).unwrap();
        assert_eq!(updated.issues, issues);
        let v = serde_json::to_value(&updated).unwrap();
        assert_eq!(v["issues"]["setups"][0]["provider"], "gitlab");
        assert_eq!(v["issues"]["projects"]["/work/widgets"], "s1");
    }

    #[test]
    fn suggest_worktree_defaults_on_and_persists() {
        assert!(AgentSettings::default().suggest_worktree);
        // A legacy file without the field loads as enabled.
        let legacy: AgentSettings = serde_json::from_str(r#"{"mergeMode":"merge"}"#).unwrap();
        assert!(legacy.suggest_worktree);

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("agents.json");
        let store = AgentSettingsStore::new();
        store.set_path(file.clone());
        let updated = store.set_suggest_worktree(false).unwrap();
        assert!(!updated.suggest_worktree);

        let reloaded = AgentSettingsStore::new();
        reloaded.set_path(file);
        assert!(!reloaded.get().suggest_worktree);
    }

    #[test]
    fn remember_sessions_defaults_off_and_persists() {
        assert!(!AgentSettings::default().remember_sessions);
        // A legacy file without the field loads as disabled (opt-in, unlike
        // suggest_worktree's opt-out default).
        let legacy: AgentSettings = serde_json::from_str(r#"{"mergeMode":"merge"}"#).unwrap();
        assert!(!legacy.remember_sessions);

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("agents.json");
        let store = AgentSettingsStore::new();
        store.set_path(file.clone());
        let updated = store.set_remember_sessions(true).unwrap();
        assert!(updated.remember_sessions);

        let reloaded = AgentSettingsStore::new();
        reloaded.set_path(file);
        assert!(reloaded.get().remember_sessions);
    }

    #[test]
    fn remove_exited_agents_after_defaults_to_five_minutes_and_persists() {
        assert_eq!(
            AgentSettings::default().remove_exited_agents_after_minutes,
            5
        );
        // A legacy file without the field loads as the default, so an
        // existing install gets the cleanup too.
        let legacy: AgentSettings = serde_json::from_str(r#"{"mergeMode":"merge"}"#).unwrap();
        assert_eq!(legacy.remove_exited_agents_after_minutes, 5);

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("agents.json");
        let store = AgentSettingsStore::new();
        store.set_path(file.clone());
        let updated = store.set_remove_exited_agents_after(0).unwrap();
        assert_eq!(updated.remove_exited_agents_after_minutes, 0);
        let raw = std::fs::read_to_string(&file).unwrap();
        assert!(
            raw.contains(r#""removeExitedAgentsAfterMinutes": 0"#),
            "file: {raw}"
        );

        let reloaded = AgentSettingsStore::new();
        reloaded.set_path(file);
        assert_eq!(reloaded.get().remove_exited_agents_after_minutes, 0);
    }

    #[test]
    fn remove_exited_agents_after_is_bounded() {
        let store = AgentSettingsStore::new();
        let max = MAX_REMOVE_EXITED_AGENTS_AFTER_MINUTES;
        assert_eq!(
            store
                .set_remove_exited_agents_after(max)
                .unwrap()
                .remove_exited_agents_after_minutes,
            max
        );
        let err = store.set_remove_exited_agents_after(max + 1).unwrap_err();
        assert!(matches!(err, CoreError::InvalidInput(_)));
        // The refused value left the stored one alone.
        assert_eq!(store.get().remove_exited_agents_after_minutes, max);
    }

    #[test]
    fn remove_exited_agents_after_scales_by_the_minute_and_zero_is_never() {
        let minute = std::time::Duration::from_millis(10);
        let mut settings = AgentSettings::default();
        assert_eq!(
            settings.remove_exited_agents_after(minute),
            Some(std::time::Duration::from_millis(50))
        );
        settings.remove_exited_agents_after_minutes = 0;
        assert_eq!(settings.remove_exited_agents_after(minute), None);
        // A hand-edited value past the bound is held to it.
        settings.remove_exited_agents_after_minutes = u32::MAX;
        assert_eq!(
            settings.remove_exited_agents_after(minute),
            Some(minute * MAX_REMOVE_EXITED_AGENTS_AFTER_MINUTES)
        );
    }

    #[test]
    fn assistant_autonomy_defaults_to_confirming_and_persists() {
        assert_eq!(
            AgentSettings::default().assistant.autonomy,
            AutonomyMode::ConfirmDestructive
        );
        // A legacy file without the section loads as the default.
        let legacy: AgentSettings = serde_json::from_str(r#"{"mergeMode":"merge"}"#).unwrap();
        assert_eq!(legacy.assistant.autonomy, AutonomyMode::ConfirmDestructive);

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("agents.json");
        let store = AgentSettingsStore::new();
        store.set_path(file.clone());
        let updated = store
            .set_assistant_autonomy(AutonomyMode::ProposeAll)
            .unwrap();
        assert_eq!(updated.assistant.autonomy, AutonomyMode::ProposeAll);

        let reloaded = AgentSettingsStore::new();
        reloaded.set_path(file);
        assert_eq!(reloaded.get().assistant.autonomy, AutonomyMode::ProposeAll);
    }

    #[test]
    fn assistant_polling_defaults_to_five_minutes_and_persists() {
        let defaults = AgentSettings::default().assistant;
        assert_eq!(defaults.poll_interval_minutes, 5);
        // A legacy file without the fields loads as those same defaults —
        // an existing install keeps its interval, not a silent 0-minute off.
        let legacy: AgentSettings = serde_json::from_str(r#"{"mergeMode":"merge"}"#).unwrap();
        assert_eq!(legacy.assistant.poll_interval_minutes, 5);

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("agents.json");
        let store = AgentSettingsStore::new();
        store.set_path(file.clone());
        let updated = store
            .set_assistant_polling(AssistantPolling {
                interval_minutes: 0,
                scope: SweepScope {
                    slack_channels: vec![SweepScopeEntry {
                        id: "C1".into(),
                        label: Some("#general".into()),
                        enabled: false,
                    }],
                    ..SweepScope::default()
                },
            })
            .unwrap();
        assert_eq!(updated.assistant.poll_interval_minutes, 0);

        let reloaded = AgentSettingsStore::new();
        reloaded.set_path(file);
        let back = reloaded.get().assistant;
        assert_eq!(back.poll_interval_minutes, 0);
        assert_eq!(back.sweep_scope.slack_channels[0].id, "C1");
        assert!(!back.sweep_scope.slack_channels[0].enabled);
        assert!(back.sweep_scope.teams.is_empty());
    }

    #[test]
    fn sweep_scope_defaults_empty_and_parses_partial() {
        assert_eq!(
            AgentSettings::default().assistant.sweep_scope,
            SweepScope::default()
        );
        let legacy: AgentSettings = serde_json::from_str(r#"{"mergeMode":"merge"}"#).unwrap();
        assert_eq!(legacy.assistant.sweep_scope, SweepScope::default());
        let s: AgentSettings = serde_json::from_str(
            // With the fields of the removed global switches: ignored.
            r##"{"assistant":{"pollSlack":true,"pollTeams":true,"sweepScope":{"slackDms":true,"slackPublicChannels":false,"slackChannels":[{"id":"C1","label":"#general"}]}}}"##,
        )
        .unwrap();
        let scope = s.assistant.sweep_scope;
        assert_eq!(scope.slack_channels[0].label.as_deref(), Some("#general"));
        assert!(scope.slack_people.is_empty() && scope.teams.is_empty());
        // Written before a row could be switched off: on.
        assert!(scope.slack_channels[0].enabled);
    }

    #[test]
    fn corrupt_file_is_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("agents.json");
        std::fs::write(&file, "not json").unwrap();

        let store = AgentSettingsStore::new();
        assert!(!store.set_path(file.clone()));
        let mut settings = store.get();
        assert!(settings.assistant.lost_at.take().is_some());
        // Not on: it may have been off.
        assert!(!std::mem::replace(&mut settings.assistant.enabled, true));
        assert_eq!(settings, AgentSettings::default());
        let bad = std::fs::read_to_string(dir.path().join("agents.json.bad"));
        assert_eq!(bad.unwrap(), "not json");
        // And the next start knows it, too.
        let again = AgentSettingsStore::new();
        assert!(again.set_path(file));
        assert_eq!(again.get(), store.get());
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_can_read_the_file_whatever_was_there() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("agents.json");
        let bad = dir.path().join("agents.json.bad");
        let mode = |of| std::fs::metadata(of).unwrap().permissions().mode() & 0o777;
        for path in [&file, &bad] {
            std::fs::write(path, "{}").unwrap();
            std::fs::set_permissions(path, PermissionsExt::from_mode(0o644)).unwrap();
        }
        let store = AgentSettingsStore::new();
        assert!(store.set_path(file.clone()));
        assert_eq!((mode(&file), mode(&bad)), (0o600, 0o600));
        std::fs::remove_file(&file).unwrap();
        store.set_assistant_enabled(false).unwrap();
        assert_eq!(mode(&file), 0o600);
    }

    #[test]
    fn a_broken_file_leaves_the_assistant_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("agents.json");
        for on in [true, false] {
            let store = AgentSettingsStore::new();
            store.set_path(dir.path().join("whole.json"));
            store.set_assistant_enabled(on).unwrap();
            let whole = std::fs::read_to_string(dir.path().join("whole.json")).unwrap();
            let half = &whole[..whole.find("desktopNotifications").unwrap()];
            let odd = whole.replace("\"mergeMode\": \"", "\"mergeMode\": \"no ");
            assert_ne!(whole, odd);
            for broken in [half, &odd] {
                std::fs::write(&file, broken).unwrap();
                let store = AgentSettingsStore::new();
                assert!(!store.set_path(file.clone()));
                assert_eq!(store.get().assistant.enabled, on, "{broken}");
            }
        }
        // What is left says it of something else, or not at all.
        for left in [
            r#"{"assistant": {"#,
            r#"{"assistant": {"sweepScope": {"slack": [{"enabled": true"#,
            r#"{"other": {"enabled": true"#,
            r#"{"assistant": {"sweepScope": {"enabled": true}}}"#,
            "",
        ] {
            assert!(!was_enabled(left), "{left}");
        }
    }
}
