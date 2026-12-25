//! Routine commands: list, save, remove, run now, and what a place has to give
//! one. Only the user calls these: no MCP tool changes a routine. Changes
//! stream back as the global `routines:changed` event (see `events.rs`).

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
