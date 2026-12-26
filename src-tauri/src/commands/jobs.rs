//! Job commands: list, read, create, message, answer, write to the colleague, mark as seen, reopen.
//! Changes stream back as the global `jobs:changed` and `jobs:entry` events
//! (see `events.rs`).

use tauri::State;

use podium_core::{
    Attachment, Job, JobId, JobOrigin, JobSummary, OutgoingId, ProjectId, QuestionId,
};

use crate::error::IpcError;
use crate::state::AppState;

/// Every job without its thread, newest update first.
#[tauri::command]
pub async fn jobs_list(state: State<'_, AppState>) -> Result<Vec<JobSummary>, IpcError> {
    Ok(state.orchestrator.jobs_list())
}

/// One job with its thread.
#[tauri::command]
pub async fn job_get(state: State<'_, AppState>, id: JobId) -> Result<Job, IpcError> {
    Ok(state.orchestrator.job_get(id)?)
}

/// Create a job. The origin is always the user: the webview cannot claim to
/// be a colleague.
#[tauri::command]
pub async fn job_create(
    state: State<'_, AppState>,
    text: String,
    project_id: Option<ProjectId>,
    attachments: Vec<Attachment>,
) -> Result<JobSummary, IpcError> {
    Ok(state
        .orchestrator
        .job_create(&text, project_id, JobOrigin::You, attachments)
        .await?)
}

/// Send a message on a job; reopens a finished one.
#[tauri::command]
pub async fn job_send(state: State<'_, AppState>, id: JobId, text: String) -> Result<(), IpcError> {
    Ok(state.orchestrator.job_send(id, &text).await?)
}

/// Answer a question; refused unless it is the job's open one.
#[tauri::command]
pub async fn job_answer(
    state: State<'_, AppState>,
    id: JobId,
    question_id: QuestionId,
    answer: String,
) -> Result<(), IpcError> {
    Ok(state
        .orchestrator
        .job_answer(id, question_id, &answer)
        .await?)
}

/// Let the agent on a colleague's job change things from now on.
#[tauri::command]
pub async fn job_allow_changes(state: State<'_, AppState>, id: JobId) -> Result<(), IpcError> {
    Ok(state.orchestrator.job_allow_changes(id).await?)
}

/// Send a message to the colleague who asked, with the text as the user sees
/// it; also to try one again. The place comes from the job, never from here.
#[tauri::command]
pub async fn job_outgoing_send(
    state: State<'_, AppState>,
    id: JobId,
    outgoing_id: OutgoingId,
    text: String,
) -> Result<(), IpcError> {
    Ok(state
        .orchestrator
        .job_outgoing_send(id, outgoing_id, &text)?)
}

/// Leave a message to the colleague unsent; one that may have gone out did.
#[tauri::command]
pub async fn job_outgoing_settle(
    state: State<'_, AppState>,
    id: JobId,
    outgoing_id: OutgoingId,
) -> Result<(), IpcError> {
    Ok(state
        .orchestrator
        .job_outgoing_settle(id, outgoing_id)
        .await?)
}

/// The user looked at the job: a `ready` one becomes `done`.
#[tauri::command]
pub async fn job_seen(state: State<'_, AppState>, id: JobId) -> Result<(), IpcError> {
    Ok(state.orchestrator.job_seen(id)?)
}

/// Put a `ready` or `done` job back to work.
#[tauri::command]
pub async fn job_reopen(state: State<'_, AppState>, id: JobId) -> Result<(), IpcError> {
    Ok(state.orchestrator.job_reopen(id).await?)
}
