import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { HTMLAttributes, ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { JobSummary } from "../../ipc/jobs";
import type { ProcessInfo, ProjectInfo } from "../../ipc/types";
import type { DeskModel, RoomModel } from "../../lib/floor/types";
import { useFloorStore } from "../../state/floorStore";
import { useJobStore } from "../../state/jobStore";
import { useLayoutStore } from "../../state/layoutStore";
import { asking, atPrompt, job as jobOf } from "../jobs/testJobs";
import { proposal } from "../routines/testRoutines";
import { Room } from "./Room";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));

vi.mock("./RoomNameplate", () => ({
  RoomNameplate: () => <i data-testid="plate" />,
}));
vi.mock("./RoomWall", () => ({ RoomWall: () => <i data-testid="wall" /> }));
vi.mock("./Desk", () => ({
  Desk: ({
    process,
    variant,
    drag,
    children,
  }: {
    process: ProcessInfo;
    variant?: number;
    drag?: HTMLAttributes<HTMLElement>;
    children?: ReactNode;
  }) => (
    <div>
      <i
        data-testid="desk"
        data-id={process.id}
        data-variant={variant}
        {...drag}
      />
      {children}
    </div>
  ),
}));

const proc = (id: string) => ({ id }) as unknown as ProcessInfo;
const agents = (...ids: string[]): DeskModel[] =>
  ids.map((id) => ({ process: proc(id), job: null }));
const model = (
  over: Partial<RoomModel> = {},
  color: string | null = "#58a6ff",
) =>
  ({
    project: { id: "p1", root: "/fake/p1", color } as unknown as ProjectInfo,
    rect: { x: 40, y: 80, w: 400, h: 300 },
    desks: agents("a1", "a2"),
    marks: [],
    agents: [],
    terminals: [proc("t1")],
    services: [],
    needs: 0,
    crashed: 0,
    lit: true,
    variants: { a1: 3, a2: 5 },
    ...over,
  }) as RoomModel;

describe("Room", () => {
  it("positions at the rect and renders plate, wall, agents then terminals", () => {
    const { container, getAllByTestId, getByTestId } = render(
      <Room room={model()} />,
    );
    const root = container.firstElementChild as HTMLElement;
    expect(root.style.left).toBe("40px");
    expect(root.style.top).toBe("80px");
    expect(root.style.width).toBe("400px");
    expect(root.style.getPropertyValue("--pc")).toBe("#58a6ff");
    expect(root.dataset.room).toBe("p1");
    expect(root.dataset.lit).toBe("true");
    expect(getByTestId("plate")).toBeTruthy();
    expect(getByTestId("wall")).toBeTruthy();
    expect(getAllByTestId("desk").map((d) => d.dataset.id)).toEqual([
      "a1",
      "a2",
      "t1",
    ]);
    expect(
      getAllByTestId("desk").map((d) => d.dataset.variant ?? null),
    ).toEqual(["3", "5", null]);
  });

  it("marks unlit and uncoloured rooms", () => {
    const { container } = render(<Room room={model({ lit: false }, null)} />);
    const root = container.firstElementChild as HTMLElement;
    expect(root.dataset.lit).toBe("false");
    expect(root.dataset.tinted).toBe("false");
  });

  it("drags an agent desk onto another to reorder, terminals stay put", () => {
    const setFloorDeskOrder = vi.fn();
    useLayoutStore.setState({ setFloorDeskOrder });
    const room = model({ desks: agents("a1", "a2", "a3") });
    const { getAllByTestId } = render(<Room room={room} />);
    const [a1, a2, a3, t1] = getAllByTestId("desk");
    expect(a1.getAttribute("draggable")).toBe("true");
    expect(t1.getAttribute("draggable")).toBeNull();

    // Moving right lands after the target, moving left before it.
    fireEvent.dragStart(a1, { dataTransfer: {} });
    fireEvent.dragOver(a2);
    expect(a2.dataset.drop).toBe("true");
    fireEvent.drop(a2);
    expect(setFloorDeskOrder).toHaveBeenLastCalledWith("/fake/p1", [
      "a2",
      "a1",
      "a3",
    ]);
    expect(a2.dataset.drop).toBeUndefined();

    fireEvent.dragStart(a3, { dataTransfer: {} });
    fireEvent.drop(a1);
    expect(setFloorDeskOrder).toHaveBeenLastCalledWith("/fake/p1", [
      "a3",
      "a1",
      "a2",
    ]);

    // A drop without a drag from this room does nothing.
    fireEvent.drop(a2);
    expect(setFloorDeskOrder).toHaveBeenCalledTimes(2);
  });

  it("keeps a dragged job in place for its next agent, and the agent for its next job", () => {
    const setFloorDeskOrder = vi.fn();
    useLayoutStore.setState({ setFloorDeskOrder });
    const desks: DeskModel[] = [
      { process: proc("a1"), job: jobOf({ id: "j1" }) },
      { process: null, job: jobOf({ id: "j2", title: "Not running" }) },
    ];
    render(<Room room={model({ desks, terminals: [] })} />);
    const other = screen.getByRole("button", { name: /^Not running/ });
    fireEvent.dragStart(other, { dataTransfer: {} });
    fireEvent.drop(screen.getByTestId("desk"));
    expect(setFloorDeskOrder).toHaveBeenLastCalledWith("/fake/p1", [
      "j2",
      "j1",
      "a1",
    ]);
  });
});

describe("Room questions", () => {
  const ask = (n: number, minute: number) =>
    asking({
      id: `j${n}`,
      title: `Job ${n}`,
      updatedAt: `2024-04-03T12:0${minute}:00Z`,
      question: {
        id: `q${n}`,
        text: `Question ${n}?`,
        options: ["No", "Yes"],
        recommended: 1,
        to: "you",
      },
    });
  const roomWith = (jobs: JobSummary[]) =>
    model({
      desks: jobs.map((job, i) => ({ process: proc(`a${i}`), job })),
      marks: jobs.map((_, i) => i),
      terminals: [],
      rect: { x: 0, y: 0, w: 680, h: 450 },
    });
  const mark = (n: number) =>
    screen.getByRole("button", { name: `Question: Job ${n}` });
  const bubbles = () =>
    screen.queryAllByRole("group").map((b) => b.getAttribute("aria-label"));

  beforeEach(() => {
    useFloorStore.getState().reset();
    useJobStore.setState({ answer: vi.fn(() => Promise.resolve(true)) });
  });
  afterEach(() => vi.useRealTimers());

  it("opens one bubble, of the question that waits longest", () => {
    render(<Room room={roomWith([ask(1, 5), ask(2, 1), ask(3, 3)])} />);
    expect(bubbles()).toEqual(["Question: Job 2"]);
    expect(mark(2)).toHaveAttribute("aria-expanded", "true");
    expect(mark(1)).toHaveAttribute("aria-expanded", "false");
  });

  it("opens another one on hover, focus or click, which closes the first", () => {
    render(<Room room={roomWith([ask(1, 1), ask(2, 2), ask(3, 3)])} />);
    fireEvent.mouseEnter(mark(2));
    expect(bubbles()).toEqual(["Question: Job 2"]);
    act(() => mark(3).focus());
    expect(bubbles()).toEqual(["Question: Job 3"]);
    fireEvent.click(mark(1));
    expect(bubbles()).toEqual(["Question: Job 1"]);
    expect(useFloorStore.getState().jobId).toBeNull();
  });

  it("closes the open bubble on its mark until asked for again", async () => {
    // Real event order: entering hovers it open before the click lands.
    const user = userEvent.setup();
    const jobs = [ask(1, 1), ask(2, 2)];
    const { rerender } = render(<Room room={roomWith(jobs)} />);

    await user.click(mark(1));
    // The pointer stays on the mark, and the next question does not jump in.
    expect(bubbles()).toEqual([]);
    expect(mark(1)).toHaveAttribute("aria-expanded", "false");
    await user.click(mark(1));
    expect(bubbles()).toEqual(["Question: Job 1"]);

    await user.click(mark(1));
    await user.unhover(mark(1));
    await user.hover(mark(1));
    expect(bubbles()).toEqual(["Question: Job 1"]);

    // The first click after that hover keeps it.
    await user.click(mark(1));
    expect(bubbles()).toEqual(["Question: Job 1"]);
    await user.click(mark(1));
    expect(bubbles()).toEqual([]);
    act(() => {
      mark(1).blur();
      mark(1).focus();
    });
    expect(bubbles()).toEqual(["Question: Job 1"]);

    await user.click(mark(1));
    await user.click(mark(1));
    rerender(<Room room={roomWith([...jobs, ask(3, 3)])} />);
    expect(bubbles()).toEqual(["Question: Job 3"]);
  });

  it("leads from the bubble of a proposed routine to its thread", () => {
    const over = { question: undefined, routineDraft: proposal() };
    render(<Room room={roomWith([asking(over)])} />);
    const bubble = within(screen.getByRole("group"));
    expect(bubble.getByText(/^Create the routine/)).toBeInTheDocument();
    fireEvent.click(bubble.getByRole("button", { name: "Read and decide" }));
    expect(useFloorStore.getState().jobId).toBe("job-1");
  });

  it("leads from the bubble to the terminal", async () => {
    const job = atPrompt({ id: "j1", title: "Job 1" });
    render(<Room room={roomWith([job])} />);
    await userEvent.click(
      screen.getByRole("button", { name: "Open terminal" }),
    );
    expect(useFloorStore.getState()).toMatchObject({
      jobId: "j1",
      jobTab: "terminal",
    });
  });

  it("keeps the open bubble while others change, then takes the next", () => {
    const first = ask(1, 1);
    const { rerender } = render(<Room room={roomWith([first, ask(2, 2)])} />);
    rerender(
      <Room
        room={roomWith([
          { ...first, updatedAt: "2024-04-03T12:09:00Z" },
          ask(2, 2),
        ])}
      />,
    );
    expect(bubbles()).toEqual(["Question: Job 1"]);
    rerender(<Room room={roomWith([jobOf({ id: "j1" }), ask(2, 2)])} />);
    expect(bubbles()).toEqual(["Question: Job 2"]);
  });

  it("answers from the bubble, and does nothing else", () => {
    const { container } = render(<Room room={roomWith([ask(1, 1)])} />);
    const options = [...screen.getByRole("group").querySelectorAll("button")];
    expect(options.map((o) => o.textContent)).toEqual([
      "Yes (recommended)",
      "No",
    ]);
    expect(options[0].closest("[draggable]")).toBeNull();
    expect(options[0].closest("[data-no-pan]")).not.toBeNull();
    fireEvent.click(options[0]);
    expect(useJobStore.getState().answer).toHaveBeenCalledWith(
      "j1",
      "q1",
      "Yes",
    );
    expect(useFloorStore.getState().jobId).toBeNull();
    expect(container.querySelector("[data-drop]")).toBeNull();
  });

  it("closes to the mark when zoomed out too far; the mark opens the thread", () => {
    render(<Room room={roomWith([ask(1, 1)])} />);
    act(() => useFloorStore.getState().setCamera({ x: 0, y: 0, z: 0.5 }));
    expect(bubbles()).toEqual([]);
    fireEvent.click(mark(1));
    expect(useFloorStore.getState().jobId).toBe("j1");
    act(() => {
      useFloorStore.getState().closeJob();
      useFloorStore.getState().setCamera({ x: 0, y: 0, z: 1 });
    });
    expect(bubbles()).toEqual(["Question: Job 1"]);
  });

  it("fades the desk of a finished job where it stood, out of reach", () => {
    vi.useFakeTimers();
    const done = jobOf({ id: "j1", title: "Finished", state: "done" });
    const stays: DeskModel = { process: proc("a2"), job: null };
    const { container, rerender } = render(
      <Room room={model({ desks: [{ process: null, job: done }, stays] })} />,
    );
    rerender(<Room room={model({ desks: [stays] })} />);
    const ghost = container.querySelector<HTMLElement>("[inert]")!;
    expect(ghost).toHaveTextContent("Finished");
    expect(ghost).toHaveAttribute("aria-hidden", "true");
    expect(ghost.style.left).toBe("8px");
    act(() => vi.runAllTimers());
    expect(container.querySelector("[inert]")).toBeNull();
    expect(container).not.toHaveTextContent("Finished");
  });

  it("does not fade a desk whose job got its agent, or an agent that closed", () => {
    const job = jobOf({ id: "j1" });
    const { container, rerender } = render(
      <Room
        room={model({ desks: [{ process: null, job }, ...agents("a2")] })}
      />,
    );
    rerender(<Room room={model({ desks: [{ process: proc("a1"), job }] })} />);
    expect(container.querySelector("[inert]")).toBeNull();
  });
});
