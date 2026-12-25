import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

import { invoke } from "@tauri-apps/api/core";

import { routine } from "../components/routines/testRoutines";
import type { Routine } from "../ipc/routines";
import { useDraftStore } from "./draftStore";
import { useRoutineStore } from "./routineStore";

const initial = useRoutineStore.getState();
const store = () => useRoutineStore.getState();

beforeEach(() => {
  vi.mocked(invoke).mockReset();
  useRoutineStore.setState(initial, true);
  useDraftStore.setState({}, true);
});

describe("routineStore", () => {
  it("lets a snapshot win over a load that was on its way", async () => {
    let answer = (_: Routine[]) => {};
    vi.mocked(invoke).mockReturnValue(new Promise((r) => (answer = r)));
    const loading = store().load();
    store().applyRoutines([routine({ name: "New" })]);
    answer([routine({ name: "Old" })]);
    await loading;
    expect(store().routines[0].name).toBe("New");
  });

  it("keeps why the list did not load, until it does", async () => {
    vi.mocked(invoke).mockRejectedValueOnce({ message: "No", kind: "x" });
    await store().load();
    expect(store().problem).toBe("No");
    vi.mocked(invoke).mockResolvedValueOnce([]);
    await store().load();
    expect(store()).toMatchObject({ problem: null, loaded: true });
  });

  it("sends only the fields when it switches one", async () => {
    const r = routine({ nextRun: "2024-04-03T12:00:00Z" });
    vi.mocked(invoke).mockResolvedValue({ ...r, on: false });
    store().applyRoutines([r]);
    await store().setOn(r, false);
    const { name, prompt, place, schedule, tools, model } = r;
    expect(invoke).toHaveBeenCalledWith("routine_put", {
      id: "r-1",
      on: false,
      fields: { name, prompt, place, schedule, tools, model },
    });
    expect(store().routines).toEqual([{ ...r, on: false }]);
  });

  it("takes the draft along when it removes one, and not when refused", async () => {
    store().applyRoutines([routine()]);
    useDraftStore.setState({ "routine:r-1": {} });
    vi.mocked(invoke).mockRejectedValueOnce({ message: "No", kind: "x" });
    await expect(store().remove("r-1")).rejects.toMatchObject({
      message: "No",
    });
    expect(store().routines).toHaveLength(1);
    await store().remove("r-1");
    expect(invoke).toHaveBeenLastCalledWith("routine_remove", { id: "r-1" });
    expect(store().routines).toEqual([]);
    expect(useDraftStore.getState()["routine:r-1"]).toBeUndefined();
  });
});
