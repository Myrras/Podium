/**
 * Routines over IPC: hand-written types matching `podium_core::routines` and
 * `podium_core::inventory`, the command wrappers and the event. Rejections are
 * `IpcError`s, as in `commands.ts`.
 */

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

import type { JobId } from "./jobs";
import type { ProjectId } from "./types";

export type RoutineId = string;

export type RoutinePlace =
  | {
      type: "project";
      /** Only while the project is open. */
      id?: ProjectId;
      root: string;
      name: string;
    }
  /** No project: the Front office. */
  | { type: "office" };

export type Weekday = "mon" | "tue" | "wed" | "thu" | "fri" | "sat" | "sun";

export type RoutineSchedule =
  | { type: "hand" }
  | {
      type: "every";
      /** 1 to 1440. */
      minutes: number;
      /** Empty = every day. */
      days: Weekday[];
      /** "HH:MM" local time, both or neither; `to` before `from` = past midnight. */
      from?: string;
      to?: string;
    }
  | {
      type: "at";
      /** "HH:MM", 1 to 24 of them. */
      times: string[];
      days: Weekday[];
    };

export interface RoutineTools {
  /** Exact names, e.g. "mcp__selene__run_query". */
  mcp: string[];
  files: "none" | "read" | "edit";
  shell: boolean;
  subagents: boolean;
}

export type RoutineModel = "haiku" | "sonnet" | "opus" | "fable";

export interface RoutineFields {
  /** 1 to 60 characters, one line. */
  name: string;
  /** May start with a skill: "/connect-vragen". */
  prompt: string;
  place: RoutinePlace;
  schedule: RoutineSchedule;
  tools: RoutineTools;
  model: RoutineModel;
}

export type RoutineOutcome =
  /** Has a result; its job is on the list. */
  | "done"
  /** Found nothing; its job is gone. */
  | "quiet"
  /** Waits for the user; blocks the next run. */
  | "needsYou"
  | "running"
  /** Ended without a result, or could not start. */
  | "failed"
  /** A server it needs is down, its project is closed, or the last run still goes. */
  | "skipped";

export interface RoutineRun {
  at: string;
  outcome: RoutineOutcome;
  job?: JobId;
  why?: string;
}

export interface Routine extends RoutineFields {
  id: RoutineId;
  /** The schedule runs; one that runs by hand has no use for it. */
  on: boolean;
  /** It is on, but the assistant is off: only Run now starts it. */
  paused?: boolean;
  /** Only when on, not paused and it has a schedule. */
  nextRun?: string;
  /** Newest first, at most 20. */
  runs: RoutineRun[];
}

export interface InventoryTool {
  /** The exact name. */
  name: string;
  /** The short one, e.g. "run_query". */
  label: string;
  /** It only reads. */
  reads: boolean;
}

export interface InventoryServer {
  name: string;
  status:
    | "connected"
    | "pending"
    | "failed"
    | "needsAuth"
    | "disabled"
    | "notApproved";
  tools: InventoryTool[];
}

/** What a routine in a place can be given. */
export interface Inventory {
  cliVersion: string;
  servers: InventoryServer[];
  skills: { name: string; description: string }[];
}

/** What an agent proposes; only `routineDraftAccept` does it. */
export interface RoutineDraft {
  id: string;
  action: "create" | "change" | "remove" | "on" | "off";
  /** Which one it is about; not for `create`. */
  routine?: { id: RoutineId; name: string };
  /** For `create` and `change`: the whole of it. */
  fields?: RoutineFields;
  /** How the routine was when this was made; not for `create`. */
  before?: RoutineFields;
  /** The marks of its MCP tools, as its place had them then. */
  tools?: InventoryTool[];
  /** Why, in the agent's own words. */
  why?: string;
}

/** Every routine, by name. */
export function routinesList(): Promise<Routine[]> {
  return invoke("routines_list");
}

/** Save a routine; without an id it is a new one. */
export function routinePut(
  fields: RoutineFields,
  on: boolean,
  id?: RoutineId,
): Promise<Routine> {
  return invoke("routine_put", { id, fields, on });
}

/** Remove a routine; a run that is going on finishes. */
export function routineRemove(id: RoutineId): Promise<void> {
  return invoke("routine_remove", { id });
}

/** Run at once; refused while one runs or waits for the user. */
export function routineRun(id: RoutineId): Promise<JobId> {
  return invoke("routine_run", { id });
}

/** The servers, tools and skills of a place. Takes 2 to 10 seconds. */
export function routineInventory(
  place: RoutinePlace,
  fresh: boolean,
): Promise<Inventory> {
  return invoke("routine_inventory", { place, fresh });
}

/**
 * Agree with the proposal on a job, as shown or as changed (`fields`); refused
 * unless it is the job's open one. The routine; `null` once it is removed.
 */
export function routineDraftAccept(
  jobId: JobId,
  draftId: string,
  fields?: RoutineFields,
): Promise<Routine | null> {
  return invoke("routine_draft_accept", { jobId, draftId, fields });
}

/** Say no to the proposal on a job. */
export function routineDraftDismiss(
  jobId: JobId,
  draftId: string,
): Promise<void> {
  return invoke("routine_draft_dismiss", { jobId, draftId });
}

/** The routines changed: all of them. */
export function onRoutinesChanged(
  handler: (event: { routines: Routine[] }) => void,
): Promise<UnlistenFn> {
  return listen<{ routines: Routine[] }>("routines:changed", (e) =>
    handler(e.payload),
  );
}
