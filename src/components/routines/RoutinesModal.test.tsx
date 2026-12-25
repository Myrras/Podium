/** The whole screen: the list, the form in its place, and what they send. */

import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
  Channel: class {},
}));

import { invoke } from "@tauri-apps/api/core";

import type { Inventory, Routine, RoutinePlace } from "../../ipc/routines";
import { useDraftStore } from "../../state/draftStore";
import { useFloorStore } from "../../state/floorStore";
import { useJobStore } from "../../state/jobStore";
import { useLayoutStore } from "../../state/layoutStore";
import { useProjectStore } from "../../state/projectStore";
import { useRoutineStore } from "../../state/routineStore";
import { job } from "../jobs/testJobs";
import { RoutinesModal } from "./RoutinesModal";
import { inventory, NONE, proposal, routine } from "./testRoutines";

const initial = useRoutineStore.getState();
const at = "2024-04-03T12:00:00Z";
const inWebshop = {
  id: "proj-1",
  root: "/tmp/webshop",
  name: "Webshop",
};
/** What `routine_inventory` answers, and which commands are refused. */
let give: (place: RoutinePlace) => Promise<Inventory>;
let refuse: Record<string, string>;

const calls = (cmd: string) =>
  vi
    .mocked(invoke)
    .mock.calls.filter(([c]) => c === cmd)
    .map(([, args]) => args as Record<string, unknown>);

function show(routines: Routine[], where?: Parameters<typeof initial.show>[0]) {
  useRoutineStore.setState({ routines, loaded: true });
  useRoutineStore.getState().show(where);
  render(<RoutinesModal />);
  return userEvent.setup();
}

const button = (name: string | RegExp) => screen.getByRole("button", { name });
const field = (name: string) => screen.getByRole("textbox", { name });
const pick = (name: string) => screen.getByRole("combobox", { name });
const save = () => button("Save");

beforeEach(() => {
  give = () => Promise.resolve(inventory());
  refuse = {};
  vi.mocked(invoke)
    .mockReset()
    .mockImplementation((cmd, args) => {
      if (refuse[cmd])
        return Promise.reject({ message: refuse[cmd], kind: "refused" });
      const a = args as Record<string, unknown>;
      if (cmd === "routine_inventory") return give(a.place as RoutinePlace);
      if (cmd === "routine_put")
        return Promise.resolve({
          runs: [],
          ...(a.fields as object),
          id: a.id ?? "r-new",
          on: a.on,
        });
      return Promise.resolve(null);
    });
  useRoutineStore.setState(initial, true);
  useDraftStore.setState({}, true);
  useJobStore.setState({ jobs: {}, order: [], wanted: null });
  useFloorStore.getState().reset();
  useLayoutStore.setState({ mode: "project", assistantOpen: false });
  useProjectStore.setState({ projects: [inWebshop] } as never);
});

describe("the list", () => {
  it("shows place, schedule and how the last run went", () => {
    show([
      routine({
        nextRun: at,
        runs: [
          { at, outcome: "skipped", why: "The last run still goes" },
          { at, outcome: "needsYou", why: "Which export?" },
        ],
      }),
      routine({
        id: "r-2",
        name: "Overview",
        on: false,
        runs: [{ at, outcome: "failed", why: "It ended without a result" }],
      }),
      routine({
        id: "r-3",
        name: "Check",
        place: { type: "office" },
        schedule: { type: "hand" },
      }),
    ]);
    const [first, second, third] = screen.getAllByRole("article");
    expect(first).toHaveTextContent(
      /Webshop · Every 3 min, Mon-Fri 08:00-18:00 · Next run/,
    );
    expect(first).toHaveTextContent(/Needs you.*Which export\?/);
    expect(second).toHaveTextContent(/· Off/);
    expect(second).toHaveTextContent(/Failed.*It ended without a result/);
    expect(third).toHaveTextContent(/Front office · Only by hand/);
    expect(third).toHaveTextContent("Has not run yet");
    expect(within(third).queryByRole("switch")).toBeNull();
  });

  it("switches one on and off, and says there why not", async () => {
    const user = show([routine()]);
    const toggle = () =>
      screen.getByRole("switch", { name: "Schedule of Sample questions" });
    await user.click(toggle());
    expect(calls("routine_put")[0]).toMatchObject({ id: "r-1", on: false });
    expect(toggle()).toHaveAttribute("aria-checked", "false");

    refuse.routine_put = "Not now";
    await user.click(toggle());
    expect(screen.getByRole("alert")).toHaveTextContent("Not now");
    expect(toggle()).toHaveAttribute("aria-checked", "false");
  });

  it("says that a schedule waits for the assistant, and still runs it by hand", async () => {
    const user = show([
      routine({ paused: true }),
      routine({ id: "r-2", name: "Overview", on: false }),
    ]);
    const [paused, off] = screen.getAllByRole("article");
    expect(paused).toHaveTextContent("· Paused: the assistant is off");
    expect(within(paused).getByRole("switch")).toBeChecked();
    expect(off).toHaveTextContent("· Off");
    expect(off).not.toHaveTextContent("Paused");
    await user.click(button("Run Sample questions now"));
    expect(calls("routine_run")).toEqual([{ id: "r-1" }]);
  });

  it("runs one now, but not while it runs or waits", async () => {
    const user = show([routine()]);
    const run = () => button("Run Sample questions now");
    refuse.routine_run = "Its project is closed";
    await user.click(run());
    expect(calls("routine_run")).toEqual([{ id: "r-1" }]);
    expect(screen.getByRole("alert")).toHaveTextContent(
      "Its project is closed",
    );

    act(() =>
      useRoutineStore
        .getState()
        .applyRoutines([routine({ runs: [{ at, outcome: "running" }] })]),
    );
    await user.click(run());
    expect(run()).toHaveAttribute("title", "It is running now");
    expect(calls("routine_run")).toHaveLength(1);
  });

  it("opens the job that waits, in the panel or on the floor", async () => {
    const waits = routine({
      runs: [{ at, outcome: "needsYou", job: "job-1" }],
    });
    useJobStore.setState({ jobs: { "job-1": job() }, order: ["job-1"] });
    const user = show([waits]);
    await user.click(button("Open the job of Sample questions"));
    expect(useJobStore.getState().wanted).toBe("job-1");
    expect(useLayoutStore.getState().assistantOpen).toBe(true);
    expect(useRoutineStore.getState().open).toBe(false);

    useLayoutStore.setState({ mode: "floor" });
    act(() => useRoutineStore.getState().show());
    await user.click(
      await screen.findByRole("button", { name: /^Open the job/ }),
    );
    expect(useFloorStore.getState().jobId).toBe("job-1");
  });

  it("says why there is no list, and tries again", async () => {
    refuse.routines_list = "The file is damaged";
    await useRoutineStore.getState().load();
    useRoutineStore.setState({ open: true });
    render(<RoutinesModal />);
    expect(screen.getByRole("alert")).toHaveTextContent("The file is damaged");
    expect(screen.queryByText("No routines yet.")).toBeNull();
    refuse = {};
    vi.mocked(invoke).mockResolvedValueOnce([]);
    await userEvent.click(button("Try again"));
    expect(await screen.findByText("No routines yet.")).toBeInTheDocument();
  });
});

describe("the form", () => {
  it("makes a routine with exactly what was chosen", async () => {
    const user = show([]);
    await user.click(button("New routine"));
    expect(field("Name")).toHaveFocus();
    await user.type(field("Name"), "Questions");
    await user.selectOptions(pick("Place"), "Webshop");
    await user.type(field("Task"), "Look for questions");
    await waitFor(() => expect(pick("Start with a skill")).toBeEnabled());
    await user.selectOptions(pick("Start with a skill"), "sample-questions");
    expect(field("Task")).toHaveValue("/sample-questions Look for questions");
    await user.selectOptions(pick("When"), "Every so many minutes");
    const minutes = screen.getByRole("spinbutton", { name: "Minutes" });
    await user.clear(minutes);
    await user.type(minutes, "3");
    await user.click(button("Fri"));
    await user.selectOptions(pick("Model"), "Haiku");
    await user.click(button("data: reading only"));
    await user.click(button("claude.ai Chat: choose"));
    await user.click(screen.getByRole("checkbox", { name: "send_message" }));
    const line =
      "It may read with get_rows and list_tables; change or send with send_message.";
    expect(screen.getByText(line)).toBeInTheDocument();

    await user.click(save());
    expect(calls("routine_put")).toEqual([
      {
        id: undefined,
        on: true,
        fields: {
          name: "Questions",
          prompt: "/sample-questions Look for questions",
          place: { type: "project", ...inWebshop },
          schedule: {
            type: "every",
            minutes: 3,
            days: ["mon", "tue", "wed", "thu"],
            from: "08:00",
            to: "18:00",
          },
          tools: {
            ...NONE,
            mcp: [
              "mcp__data__get_rows",
              "mcp__data__list_tables",
              "mcp__claude_ai_Chat__send_message",
            ],
          },
          model: "haiku",
        },
      },
    ]);
    // Back on the list, which says what it may do.
    expect(screen.getByText(`Saved Questions. ${line}`)).toBeInTheDocument();
    expect(button("Questions")).toHaveFocus();
    await user.click(button("New routine"));
    expect(field("Name")).toHaveValue("");
  });

  it("changes one, which stays off when it was", async () => {
    const user = show([routine({ on: false })]);
    await user.click(button("Sample questions"));
    await user.type(field("Name"), " 2");
    await user.selectOptions(pick("When"), "At set times");
    await user.click(button("Add a time"));
    await user.click(save());
    expect(screen.getByRole("alert")).toHaveTextContent("Fill in every time.");
    expect(calls("routine_put")).toEqual([]);

    await user.type(screen.getByLabelText("Time 2"), "07:30");
    await user.click(save());
    expect(calls("routine_put")[0]).toMatchObject({
      id: "r-1",
      on: false,
      fields: {
        name: "Sample questions 2",
        schedule: { type: "at", times: ["07:30", "09:00"] },
      },
    });
  });

  it("says at the field what is missing and goes there", async () => {
    const user = show([], "new");
    await user.click(save());
    expect(field("Name")).toHaveFocus();
    expect(field("Name")).toHaveAccessibleDescription("Give it a name.");
    expect(field("Task")).toHaveAccessibleDescription("Say what it has to do.");
    expect(calls("routine_put")).toEqual([]);
  });

  it("keeps the form when saving is refused, and says so by the button", async () => {
    const user = show([routine()], { id: "r-1" });
    refuse.routine_put = "There is one with that name";
    await user.click(save());
    expect(screen.getByRole("alert")).toHaveTextContent(
      "Could not save it: There is one with that name",
    );
    expect(save()).toHaveAttribute("aria-disabled", "false");
  });

  it("keeps what was typed through Esc and closing, until it is undone", async () => {
    const user = show([routine()], { id: "r-1" });
    await user.type(field("Task"), " today{Escape}");
    // Esc went to the list, with the focus where the user came from.
    expect(button("Sample questions")).toHaveFocus();
    expect(
      screen.getByText("Your change is not saved yet"),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(useRoutineStore.getState().open).toBe(false);
    act(() => useRoutineStore.getState().show({ id: "r-1" }));
    const task = await screen.findByRole("textbox", { name: "Task" });
    expect(task).toHaveValue("Look for new questions today");
    await user.click(button("Undo changes"));
    expect(task).toHaveValue("Look for new questions");
  });

  it("follows a newer change where the user typed nothing, and says where both did", async () => {
    const user = show([routine()], { id: "r-1" });
    const change = (over: Partial<Routine>) =>
      act(() => useRoutineStore.getState().applyRoutines([routine(over)]));
    await user.type(field("Task"), " today");
    await user.selectOptions(pick("Model"), "Opus");

    // While the form is open.
    change({ name: "Questions", model: "haiku" });
    expect(field("Name")).toHaveValue("Questions");
    expect(field("Task")).toHaveValue("Look for new questions today");
    expect(pick("Model")).toHaveDisplayValue("Opus");
    const notice = () => screen.getByText(/Changed since you began/);
    expect(notice()).toHaveTextContent(
      "Changed since you began: Model. Saving replaces that with what you have here.",
    );
    expect(notice()).toHaveTextContent("Model now: Haiku");

    // Going on typing keeps the notice, also back on the value of before.
    await user.selectOptions(pick("Model"), "Sonnet");
    expect(pick("Model")).toHaveDisplayValue("Sonnet");
    expect(notice()).toHaveTextContent("Model now: Haiku");

    // And while it is closed; tools are one field.
    await user.keyboard("{Escape}");
    const tools = { ...NONE, shell: true };
    change({ name: "Questions", model: "haiku", tools });
    await user.click(button("Questions"));
    expect(notice()).toHaveTextContent("began: Model. Saving");

    await user.click(save());
    expect(calls("routine_put")[0]).toMatchObject({
      fields: {
        name: "Questions",
        prompt: "Look for new questions today",
        model: "sonnet",
        tools,
      },
    });
  });

  it("names all that differs for a draft that does not say what it was made on", () => {
    useDraftStore.setState({
      "routine:r-1": {
        name: "Sample questions",
        prompt: "Look for old questions",
        place: routine().place,
        when: { type: "hand" },
        tools: NONE,
        model: "sonnet",
      },
    });
    show([routine()], { id: "r-1" });
    expect(screen.getByText(/Changed since you began/)).toHaveTextContent(
      "began: Task, When. Saving",
    );
  });

  it("asks before it removes one", async () => {
    const user = show([routine()], { id: "r-1" });
    await user.click(button("Remove"));
    expect(button("Keep")).toHaveFocus();
    await user.keyboard("{Escape}");
    expect(calls("routine_remove")).toEqual([]);

    await user.click(button("Remove"));
    refuse.routine_remove = "The disk is full";
    await user.click(button("Remove"));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "The disk is full",
    );
    refuse = {};
    await user.click(button("Remove"));
    expect(calls("routine_remove")).toHaveLength(2);
    expect(await screen.findByText("Removed Sample questions.")).toBeVisible();
    expect(screen.getByText("No routines yet.")).toBeInTheDocument();
  });

  it("keeps the tools on another place and names what is not there", async () => {
    const mcp = ["mcp__data__get_rows", "mcp__claude_ai_Chat__send_message"];
    give = (place) =>
      Promise.resolve(
        place.type === "office"
          ? inventory({ servers: inventory().servers.slice(1) })
          : inventory(),
      );
    const user = show([routine({ tools: { ...NONE, mcp } })], { id: "r-1" });
    await screen.findByRole("region", { name: "data" });
    expect(screen.queryByText(/Not in/)).toBeNull();
    await user.selectOptions(pick("Place"), "Front office");
    expect(
      await screen.findByText(/Not in Front office now: get_rows/),
    ).toBeInTheDocument();
    await user.click(save());
    expect(calls("routine_put")[0]).toMatchObject({
      fields: { place: { type: "office" }, tools: { mcp } },
    });
  });

  it("drops the answer of a place that is no longer chosen", async () => {
    let late = (_: Inventory) => {};
    give = (place) =>
      place.type === "project"
        ? new Promise((r) => (late = r))
        : Promise.resolve(inventory({ servers: [] }));
    const user = show([routine()], { id: "r-1" });
    expect(screen.getByText(/Asking Webshop/)).toBeInTheDocument();
    await user.selectOptions(pick("Place"), "Front office");
    await act(async () => late(inventory()));
    expect(screen.queryByRole("region", { name: "data" })).toBeNull();
    expect(screen.getByText(/Front office has no servers/)).toBeInTheDocument();
  });

  it("asks a place again, afresh, and says when that fails", async () => {
    const user = show([routine()], { id: "r-1" });
    await screen.findByRole("region", { name: "data" });
    refuse.routine_inventory = "Claude Code did not answer";
    await user.click(button("Ask again"));
    expect(calls("routine_inventory").map((a) => a.fresh)).toEqual([
      false,
      true,
    ]);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Claude Code did not answer",
    );
    // What was known stays.
    expect(screen.getByRole("region", { name: "data" })).toBeInTheDocument();
  });

  it("shows the folder of a project that is called like another place", async () => {
    const office = { id: "proj-2", root: "/tmp/office", name: "Front office" };
    const other = { id: "proj-3", root: "/tmp/other", name: "webshop" };
    useProjectStore.setState({
      projects: [inWebshop, office, other],
    } as never);
    const user = show([
      routine(),
      routine({ id: "r-2", name: "Real", place: { type: "office" } }),
      routine({
        id: "r-3",
        name: "Not real",
        place: { type: "project", ...office },
      }),
    ]);
    const places = screen
      .getAllByText(/ · Every/)
      .map((line) => line.textContent?.split(" · ")[0]);
    expect(places).toEqual([
      "Webshop (/tmp/webshop)",
      "Front office",
      "Front office (/tmp/office)",
    ]);
    await user.click(button("Not real"));
    expect(pick("Place")).toHaveDisplayValue("Front office (/tmp/office)");
    const options = within(pick("Place")).getAllByRole("option");
    expect(options.map((option) => option.textContent)).toEqual([
      "Front office",
      "Webshop (/tmp/webshop)",
      "Front office (/tmp/office)",
      "webshop (/tmp/other)",
    ]);
  });

  it("does not ask a closed project, and keeps it as the place", async () => {
    useProjectStore.setState({ projects: [] });
    const user = show([routine()], { id: "r-1" });
    expect(pick("Place")).toHaveDisplayValue("Webshop (not open)");
    expect(screen.getByText(/Open the project Webshop/)).toBeInTheDocument();
    expect(calls("routine_inventory")).toEqual([]);
    await user.click(save());
    expect(calls("routine_put")[0]).toMatchObject({
      fields: {
        place: { type: "project", root: "/tmp/webshop", name: "Webshop" },
      },
    });
  });

  it("shows the last runs, each with the way to its job", async () => {
    useJobStore.setState({ jobs: { "job-1": job() }, order: ["job-1"] });
    const user = show(
      [
        routine({
          runs: [
            { at, outcome: "done", job: "job-1" },
            { at: "2024-04-03T11:00:00Z", outcome: "quiet" },
            { at: "2024-04-03T10:00:00Z", outcome: "done", job: "gone" },
            { at: "2024-04-03T09:00:00Z", outcome: "skipped", why: "Down" },
          ],
        }),
      ],
      { id: "r-1" },
    );
    const runs = within(screen.getByRole("region", { name: "Last runs" }));
    expect(runs.getAllByRole("listitem")).toHaveLength(3);
    await user.click(runs.getByRole("button", { name: "Show all 4" }));
    expect(runs.getAllByRole("listitem")[3]).toHaveTextContent("SkippedDown");
    await user.click(runs.getByRole("button", { name: /^Open the job/ }));
    expect(useJobStore.getState().wanted).toBe("job-1");
  });

  it("says so when the routine is gone", async () => {
    const user = show([], { id: "r-1" });
    expect(screen.getByText(/no longer there/)).toBeInTheDocument();
    await user.click(button("← Back"));
    expect(button("New routine")).toHaveFocus();
  });
});

describe("what an agent proposes", () => {
  const seed = (draft?: ReturnType<typeof proposal>) =>
    useJobStore.setState({
      jobs: { "job-1": job({ state: "needsYou", routineDraft: draft }) },
    });

  it("opens filled in, and saving it agrees with those fields", async () => {
    seed(proposal());
    const user = show([], { job: "job-1" });
    expect(field("Name")).toHaveValue("Sample questions");
    expect(screen.getByText(/Nothing happens until/)).toBeInTheDocument();
    await screen.findByRole("region", { name: "data" });
    await user.clear(field("Name"));
    await user.click(button("Create"));
    expect(screen.getByText("Give it a name.")).toBeInTheDocument();
    await user.type(field("Name"), "Mine");
    refuse.routine_draft_accept = "This proposal is no longer open";
    await user.click(button("Create"));
    expect(await screen.findByRole("alert")).toHaveTextContent("no longer");
    expect(field("Name")).toHaveValue("Mine");
    refuse = {};
    await user.click(button("Create"));
    await waitFor(() => expect(useRoutineStore.getState().open).toBe(false));
    expect(calls("routine_draft_accept")[1]).toEqual({
      jobId: "job-1",
      draftId: "d-1",
      fields: { ...proposal().fields, name: "Mine" },
    });
    expect(calls("routine_put")).toEqual([]);
  });

  it("goes back to the job, and says when it is no longer open", async () => {
    seed(proposal());
    const user = show([], { job: "job-1" });
    act(() => seed(undefined));
    expect(screen.getByText(/proposal is no longer open/)).toBeInTheDocument();
    await user.click(button("← Back"));
    expect(useRoutineStore.getState().open).toBe(false);
  });
});
