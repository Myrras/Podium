import { fireEvent, render } from "@testing-library/react";
import type { HTMLAttributes } from "react";
import { describe, expect, it, vi } from "vitest";
import type { ProcessInfo, ProjectInfo } from "../../ipc/types";
import type { RoomModel } from "../../lib/floor/types";
import { useLayoutStore } from "../../state/layoutStore";
import { Room } from "./Room";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

vi.mock("./RoomNameplate", () => ({
  RoomNameplate: () => <i data-testid="plate" />,
}));
vi.mock("./RoomWall", () => ({ RoomWall: () => <i data-testid="wall" /> }));
vi.mock("./Desk", () => ({
  Desk: ({
    process,
    variant,
    drag,
  }: {
    process: ProcessInfo;
    variant?: number;
    drag?: HTMLAttributes<HTMLElement>;
  }) => (
    <i
      data-testid="desk"
      data-id={process.id}
      data-variant={variant}
      {...drag}
    />
  ),
}));

const proc = (id: string) => ({ id }) as unknown as ProcessInfo;
const model = (
  over: Partial<RoomModel> = {},
  color: string | null = "#58a6ff",
) =>
  ({
    project: { id: "p1", root: "/fake/p1", color } as unknown as ProjectInfo,
    rect: { x: 40, y: 80, w: 400, h: 300 },
    agents: [proc("a1"), proc("a2")],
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
    const room = model({ agents: [proc("a1"), proc("a2"), proc("a3")] });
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
});
