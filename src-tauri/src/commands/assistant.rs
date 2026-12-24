//! Personal-assistant commands: sending a turn, replaying the stored transcript, starting over, its memory and the user's
//! rules, the
//! autonomy, proactivity, external-poll and
//! message-queue settings, the trusted colleagues, deciding on a proposed action, and managing the
//! pending-input queue (edit/remove a waiting message, interrupt the running
//! turn), the Responses list (read, mark as read, reply), and its sub-agents
//! (list, stop). Replies (and the
//! outcome of a proposal, queue and Responses changes) stream back as global
//! `assistant:event` events (see `events.rs`).

use tauri::State;

use uuid::Uuid;

use podium_core::assistant::{AssistantPolling, SweepScope};
use podium_core::{
    Attachment, AutonomyMode, Colleagues, JobId, JobProject, LabelledResponse, PendingId,
    ProcessId, ProposalId, ResponseId, ResponseState, Rule, Rules, SubagentInfo, TranscriptEntry,
};

use crate::error::IpcError;
use crate::state::AppState;

/// Send a chat turn to the assistant, spawning its headless session on first
/// use. `attachments` ride along per `podium_core::Attachment`: an image
/// travels inline (read from disk first when only a path was given), other
/// files pass their absolute path — or inline text when there is none — for
/// the assistant's own `Read` tool. An attachment over the limits is refused
/// on its own; the rest of the message still goes. The reply arrives as
/// `assistant:event` payloads, not as the return value.
///
/// Returns whether the message went straight into the session; `false` means
/// it is waiting behind a turn already running (including one Podium started
/// for itself, which the panel has no other way of knowing about).
#[tauri::command]
pub async fn assistant_send(
    state: State<'_, AppState>,
    text: String,
    attachments: Vec<Attachment>,
) -> Result<bool, IpcError> {
    Ok(state
        .orchestrator
        .assistant_send_with_attachments(&text, attachments)
        .await?)
}

/// The stored chat rows, oldest first — what the panel replays on startup.
#[tauri::command]
pub async fn assistant_transcript(
    state: State<'_, AppState>,
) -> Result<Vec<TranscriptEntry>, IpcError> {
    Ok(state.orchestrator.assistant_transcript())
}

/// Drop the conversation (session, transcript and pending proposals) and
/// start fresh. The assistant's memory is deliberately kept. Its sub-agents
/// keep running into the new conversation unless `stop_subagents` — the
/// keep-or-stop choice the UI asks the user for when any are queued or
/// running.
#[tauri::command]
pub async fn assistant_new_conversation(
    state: State<'_, AppState>,
    stop_subagents: bool,
) -> Result<(), IpcError> {
    state
        .orchestrator
        .assistant_new_conversation(stop_subagents)
        .await;
    Ok(())
}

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

/// What the assistant remembers across conversations (empty when it has
/// written nothing yet).
#[tauri::command]
pub async fn assistant_memory_get(state: State<'_, AppState>) -> Result<String, IpcError> {
    Ok(state.orchestrator.assistant_memory())
}

/// Replace that memory; an empty `content` clears it.
#[tauri::command]
pub async fn assistant_memory_set(
    state: State<'_, AppState>,
    content: String,
) -> Result<(), IpcError> {
    state.orchestrator.set_assistant_memory(&content)?;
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

/// The assistant's current autonomy mode (how much it may do unasked).
#[tauri::command]
pub async fn assistant_autonomy_get(state: State<'_, AppState>) -> Result<AutonomyMode, IpcError> {
    Ok(state.orchestrator.assistant_autonomy())
}

/// Change the autonomy mode; returns what was stored.
#[tauri::command]
pub async fn assistant_autonomy_set(
    state: State<'_, AppState>,
    mode: AutonomyMode,
) -> Result<AutonomyMode, IpcError> {
    Ok(state.orchestrator.set_assistant_autonomy(mode).await?)
}

/// Whether the personal assistant is turned on.
#[tauri::command]
pub async fn assistant_enabled_get(state: State<'_, AppState>) -> Result<bool, IpcError> {
    Ok(state.orchestrator.assistant_enabled())
}

/// Turn the assistant off or on; returns what was stored. Off kills its
/// session and stops its sub-agents; transcript, memory and Responses stay.
#[tauri::command]
pub async fn assistant_enabled_set(
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<bool, IpcError> {
    Ok(state.orchestrator.set_assistant_enabled(enabled).await?)
}

/// Whether Podium sends desktop notifications for Responses items and runs
/// the external Slack/Teams sweep.
#[tauri::command]
pub async fn assistant_proactivity_get(state: State<'_, AppState>) -> Result<bool, IpcError> {
    Ok(state.orchestrator.assistant_proactivity())
}

/// Turn those nudges on or off; returns what was stored.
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

/// What a trusted colleague reads when an agent starts; empty for nothing.
#[tauri::command]
pub async fn assistant_on_it_text_set(
    state: State<'_, AppState>,
    text: String,
) -> Result<Colleagues, IpcError> {
    Ok(state.orchestrator.set_on_it_text(&text)?)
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

/// Confirm (`approved`) or reject one proposed action. A confirmed proposal
/// runs now; the outcome arrives as `assistant:event` payloads.
#[tauri::command]
pub async fn assistant_resolve_proposal(
    state: State<'_, AppState>,
    id: ProposalId,
    approved: bool,
) -> Result<(), IpcError> {
    state
        .orchestrator
        .resolve_assistant_proposal(id, approved)
        .await?;
    Ok(())
}

/// Change a waiting user message's text before it is delivered. Nudges and
/// proposal-outcome notices are not editable — they are Podium's own text.
#[tauri::command]
pub async fn assistant_queue_edit(
    state: State<'_, AppState>,
    id: PendingId,
    text: String,
) -> Result<(), IpcError> {
    state.orchestrator.assistant_queue_edit(id, &text).await?;
    Ok(())
}

/// Push a waiting user message into the running turn instead of letting it
/// wait for its own — the per-message escape hatch from the queue.
#[tauri::command]
pub async fn assistant_queue_send_now(
    state: State<'_, AppState>,
    id: PendingId,
) -> Result<(), IpcError> {
    state.orchestrator.assistant_queue_send_now(id).await?;
    Ok(())
}

/// Withdraw a waiting user message so nothing is delivered for it.
#[tauri::command]
pub async fn assistant_queue_remove(
    state: State<'_, AppState>,
    id: PendingId,
) -> Result<(), IpcError> {
    state.orchestrator.assistant_queue_remove(id).await?;
    Ok(())
}

/// Stop the assistant's current turn, if any, and immediately hand the next
/// waiting message over rather than for a `TurnEnd` that would never come.
/// With nothing running this is a no-op.
#[tauri::command]
pub async fn assistant_interrupt(state: State<'_, AppState>) -> Result<(), IpcError> {
    state.orchestrator.assistant_interrupt().await?;
    Ok(())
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

/// Answer one Responses item: the reply goes to the assistant as the user's
/// message and the item is removed. Returns delivered-or-queued, as
/// `assistant_send`.
#[tauri::command]
pub async fn assistant_response_reply(
    state: State<'_, AppState>,
    id: ResponseId,
    text: String,
) -> Result<bool, IpcError> {
    Ok(state
        .orchestrator
        .reply_assistant_response(id, &text)
        .await?)
}
