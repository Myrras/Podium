/**
 * Every routine, and which part of their screen is open.
 *
 * The backend owns the list, as with the jobs: `routines:changed` brings all of
 * them. A command that is refused rejects with its `IpcError`; the screen says
 * so where the user pressed.
 */

import { create } from "zustand";

import { toIpcError } from "../ipc/commands";
import type { JobId } from "../ipc/jobs";
import {
  routinePut,
  routineRemove,
  routineRun,
  routinesList,
  type Routine,
  type RoutineFields,
  type RoutineId,
} from "../ipc/routines";
import { fieldsOf } from "../lib/routines";
import { keepDraft } from "./draftStore";

/** Bumped by every snapshot, so a `load` that started before one is dropped. */
let snapshotGen = 0;

export const routineDraftKey = (id: RoutineId | "new") => `routine:${id}`;

interface RoutineStoreState {
  /** By name. */
  routines: Routine[];
  loaded: boolean;
  /** Why the list could not be loaded. */
  problem: string | null;
  /**
   * The screen is open: on the list, on one routine's form, or on that of what
   * the agent on a job proposes.
   */
  open: boolean;
  at: "list" | "new" | { id: RoutineId } | { job: JobId };
  load: () => Promise<void>;
  /** Event applier for `routines:changed`. */
  applyRoutines: (routines: Routine[]) => void;
  /** Open the screen, on the list unless told otherwise. */
  show: (at?: RoutineStoreState["at"]) => void;
  close: () => void;
  put: (fields: RoutineFields, on: boolean, id?: RoutineId) => Promise<Routine>;
  setOn: (routine: Routine, on: boolean) => Promise<void>;
  run: (id: RoutineId) => Promise<void>;
  remove: (id: RoutineId) => Promise<void>;
}

const byName = (a: Routine, b: Routine) => a.name.localeCompare(b.name);

export const useRoutineStore = create<RoutineStoreState>((set, get) => ({
  routines: [],
  loaded: false,
  problem: null,
  open: false,
  at: "list",

  load: async () => {
    const gen = snapshotGen;
    try {
      const routines = await routinesList();
      if (gen === snapshotGen) set({ routines, loaded: true, problem: null });
    } catch (e) {
      if (gen === snapshotGen) set({ problem: toIpcError(e).message });
    }
  },
  applyRoutines: (routines) => {
    snapshotGen++;
    set({ routines, loaded: true, problem: null });
  },

  show: (at = "list") => set({ open: true, at }),
  close: () => set({ open: false }),

  put: async (fields, on, id) => {
    const gen = snapshotGen;
    const saved = await routinePut(fields, on, id);
    // The snapshot with it is usually here already, and newer.
    if (gen === snapshotGen) {
      snapshotGen++;
      set((s) => ({
        routines: [...s.routines.filter((r) => r.id !== saved.id), saved].sort(
          byName,
        ),
      }));
    }
    return saved;
  },
  setOn: async (routine, on) => {
    await get().put(fieldsOf(routine), on, routine.id);
  },
  run: async (id) => {
    await routineRun(id);
  },
  remove: async (id) => {
    await routineRemove(id);
    snapshotGen++;
    set((s) => ({ routines: s.routines.filter((r) => r.id !== id) }));
    keepDraft(routineDraftKey(id), undefined);
  },
}));
