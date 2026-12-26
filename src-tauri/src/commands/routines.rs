//! Routine commands: list, save, remove, run now, what a place has to give one,
//! and the user's answer to what an agent proposes. Only the user calls these:
//! no MCP tool changes a routine. Changes stream back as the global
//! `routines:changed` event (see `events.rs`).

use tauri::State;

use podium_core::inventory::Inventory;
use podium_core::{JobId, Routine, RoutineFields, RoutineId, RoutinePlace};

use crate::error::IpcError;
use crate::state::AppState;

/// Every routine, by name.
#[tauri::command]
pub async fn routines_list(state: State<'_, AppState>) -> Result<Vec<Routine>, IpcError> {
    Ok(state.orchestrator.routines_list())
}

/// Save a routine; without an id it is a new one.
#[tauri::command]
pub async fn routine_put(
    state: State<'_, AppState>,
    id: Option<RoutineId>,
    fields: RoutineFields,
    on: bool,
) -> Result<Routine, IpcError> {
    Ok(state.orchestrator.routine_put(id, fields, on)?)
}

/// Remove a routine; a run that is going on finishes.
#[tauri::command]
pub async fn routine_remove(state: State<'_, AppState>, id: RoutineId) -> Result<(), IpcError> {
    Ok(state.orchestrator.routine_remove(id)?)
}

/// Run a routine now; refused while a run goes on or waits for the user.
#[tauri::command]
pub async fn routine_run(state: State<'_, AppState>, id: RoutineId) -> Result<JobId, IpcError> {
    Ok(state.orchestrator.routine_run(id).await?)
}

/// The servers, tools and skills of a place.
#[tauri::command]
pub async fn routine_inventory(
    state: State<'_, AppState>,
    place: RoutinePlace,
    fresh: bool,
) -> Result<Inventory, IpcError> {
    Ok(state.orchestrator.routine_inventory(&place, fresh).await?)
}

/// The user agrees with the proposal on a job, as it is shown or as they
/// changed it (`fields`); refused unless it is the job's open one. The routine;
/// none once that is removed.
#[tauri::command]
pub async fn routine_draft_accept(
    state: State<'_, AppState>,
    job_id: JobId,
    draft_id: RoutineId,
    fields: Option<RoutineFields>,
) -> Result<Option<Routine>, IpcError> {
    let orch = &state.orchestrator;
    Ok(orch.routine_draft_accept(job_id, draft_id, fields)?)
}

/// The user says no to the proposal on a job.
#[tauri::command]
pub async fn routine_draft_dismiss(
    state: State<'_, AppState>,
    job_id: JobId,
    draft_id: RoutineId,
) -> Result<(), IpcError> {
    Ok(state.orchestrator.routine_draft_dismiss(job_id, draft_id)?)
}
