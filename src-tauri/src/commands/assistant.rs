//! Assistant commands: its settings (start at once or ask, on or off,
//! notifications, the routine check of Slack and Teams, trusted colleagues),
//! the user's rules, the Responses list, and the agents without a project
//! (list, stop). Changes stream back as global `assistant:event` events (see
//! `events.rs`). The jobs have commands of their own (`job.rs`).

use tauri::State;

use uuid::Uuid;

use podium_core::assistant::{AssistantPolling, SweepScope};
use podium_core::{
    AutonomyMode, Colleagues, JobId, JobProject, LabelledResponse, ProcessId, ResponseState, Rule,
    Rules, SubagentInfo,
};

use crate::error::IpcError;
use crate::state::AppState;

/// The assistant's sub-agents, oldest first: queued, running, and ended ones
/// still lingering. Changes stream as `assistant:event` `subagentsChanged`.
#[tauri::command]
pub async fn assistant_subagents_list(
    state: State<'_, AppState>,
) -> Result<Vec<SubagentInfo>, IpcError> {
    Ok(state.orchestrator.list_subagents())
}

/// The user stopped one sub-agent from the panel: ungated (it is their own
/// click); a queued one is cancelled, a running one stopped.
#[tauri::command]
pub async fn assistant_subagent_stop(
    state: State<'_, AppState>,
    id: ProcessId,
) -> Result<(), IpcError> {
    state.orchestrator.stop_subagent(id).await?;
    Ok(())
}

/// The user's rules (Settings → Assistant → Rules).
#[tauri::command]
pub async fn rules_list(state: State<'_, AppState>) -> Result<Rules, IpcError> {
    Ok(state.orchestrator.rules().list())
}

#[tauri::command]
pub async fn rule_add(
    state: State<'_, AppState>,
    text: String,
    project: Option<JobProject>,
) -> Result<Rules, IpcError> {
    Ok(state.orchestrator.rules().add(&text, project)?)
}

/// Change a rule, or bring a removed one back at `at`.
#[tauri::command]
pub async fn rule_put(
    state: State<'_, AppState>,
    rule: Rule,
    at: usize,
) -> Result<Rules, IpcError> {
    Ok(state.orchestrator.rules().put(rule, at)?)
}

#[tauri::command]
pub async fn rule_remove(state: State<'_, AppState>, id: Uuid) -> Result<Rules, IpcError> {
    Ok(state.orchestrator.rules().remove(id)?)
}

/// Whether an agent starts on a request without asking.
#[tauri::command]
pub async fn assistant_autonomy_get(state: State<'_, AppState>) -> Result<AutonomyMode, IpcError> {
    Ok(state.orchestrator.assistant_autonomy())
}

/// Change that; returns what was stored.
#[tauri::command]
pub async fn assistant_autonomy_set(
    state: State<'_, AppState>,
    mode: AutonomyMode,
) -> Result<AutonomyMode, IpcError> {
    Ok(state.orchestrator.set_assistant_autonomy(mode)?)
}

/// Whether the assistant is turned on.
#[tauri::command]
pub async fn assistant_enabled_get(state: State<'_, AppState>) -> Result<bool, IpcError> {
    Ok(state.orchestrator.assistant_enabled())
}

/// Turn the assistant off or on; returns what was stored. Agents that already
/// work go on.
#[tauri::command]
pub async fn assistant_enabled_set(
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<bool, IpcError> {
    Ok(state.orchestrator.set_assistant_enabled(enabled)?)
}

/// Whether Podium sends desktop notifications.
#[tauri::command]
pub async fn assistant_proactivity_get(state: State<'_, AppState>) -> Result<bool, IpcError> {
    Ok(state.orchestrator.assistant_proactivity())
}

/// Turn those on or off; returns what was stored.
#[tauri::command]
pub async fn assistant_proactivity_set(
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<bool, IpcError> {
    Ok(state.orchestrator.set_assistant_proactivity(enabled)?)
}

/// How often the assistant sweeps the user's external sources, and which of
/// them it looks at. `intervalMinutes` of 0 turns the sweep off.
#[tauri::command]
pub async fn assistant_polling_get(
    state: State<'_, AppState>,
) -> Result<AssistantPolling, IpcError> {
    Ok(state.orchestrator.assistant_polling())
}

/// Change those; returns what was stored. A new interval is picked up by the
/// running watcher on its next tick — no restart needed.
#[tauri::command]
pub async fn assistant_polling_set(
    state: State<'_, AppState>,
    interval_minutes: u64,
    scope: SweepScope,
) -> Result<AssistantPolling, IpcError> {
    Ok(state.orchestrator.set_assistant_polling(AssistantPolling {
        interval_minutes,
        scope,
    })?)
}

/// The colleagues whose requests start without the user, and those who wrote
/// and are not on that list.
#[tauri::command]
pub async fn assistant_colleagues_get(state: State<'_, AppState>) -> Result<Colleagues, IpcError> {
    Ok(state.orchestrator.colleagues())
}

/// Trust the colleague who asked for `job`: there is no way to name an id.
/// This one and the two below return what [`assistant_colleagues_get`] does.
#[tauri::command]
pub async fn assistant_colleague_trust(
    state: State<'_, AppState>,
    job: JobId,
) -> Result<Colleagues, IpcError> {
    Ok(state.orchestrator.trust_colleague(job)?)
}

/// Whether answers go to this colleague by themselves.
#[tauri::command]
pub async fn assistant_colleague_auto_answer(
    state: State<'_, AppState>,
    source: String,
    id: String,
    enabled: bool,
) -> Result<Colleagues, IpcError> {
    Ok(state
        .orchestrator
        .set_colleague_auto_answer(&source, &id, enabled)?)
}

/// Stop trusting this colleague; jobs that run go on.
#[tauri::command]
pub async fn assistant_colleague_remove(
    state: State<'_, AppState>,
    source: String,
    id: String,
) -> Result<Colleagues, IpcError> {
    Ok(state.orchestrator.remove_colleague(&source, &id)?)
}

/// The assistant's Responses list, newest first.
#[tauri::command]
pub async fn assistant_responses_list(
    state: State<'_, AppState>,
) -> Result<Vec<LabelledResponse>, IpcError> {
    Ok(state
        .orchestrator
        .assistant_responses()
        .into_iter()
        .map(LabelledResponse::from)
        .collect())
}

/// Park, unpark (`open`) or dismiss one Responses item by key.
#[tauri::command]
pub async fn assistant_set_response_state(
    app: State<'_, AppState>,
    key: String,
    state: ResponseState,
) -> Result<(), IpcError> {
    app.orchestrator.set_assistant_response_state(&key, state)?;
    Ok(())
}
