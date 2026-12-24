import { describe, expect, it } from "vitest";
import type { ProjectId } from "../../ipc/types";
import type { RoomModel } from "./types";
import { type EdgeMark, edgeSpot, waypoints } from "./waypoints";

const room = (id: string, x: number, y: number, needs = 1, crashed = 0) =>
  ({
    project: { id: id as ProjectId },
    rect: { x, y, w: 400, h: 400 },
    needs,
    crashed,
  }) as unknown as RoomModel;
const cam = { x: 0, y: 0, z: 1 };
const vp = { w: 1000, h: 600 };

/** No two markers cover each other and all lie inside `view`. */
function expectApart(marks: EdgeMark[], view: { w: number; h: number }) {
  marks.forEach((a, i) => {
    expect(a.x - a.w / 2).toBeGreaterThanOrEqual(0);
    expect(a.x + a.w / 2).toBeLessThanOrEqual(view.w);
    expect(a.y - a.h / 2).toBeGreaterThanOrEqual(0);
    expect(a.y + a.h / 2).toBeLessThanOrEqual(view.h);
    for (const b of marks.slice(i + 1))
      expect(
        Math.abs(a.x - b.x) >= (a.w + b.w) / 2 ||
          Math.abs(a.y - b.y) >= (a.h + b.h) / 2,
      ).toBe(true);
  });
}

describe("waypoints", () => {
  it("skips quiet rooms and rooms in view", () => {
    expect(waypoints([room("a", 2000, 0, 0, 0)], cam, vp)).toEqual([]);
    expect(waypoints([room("a", 100, 100)], cam, vp)).toEqual([]);
  });

  it("marks an out-of-view room on the edge, pointing at it", () => {
    const [m] = waypoints([room("a", 2000, 100, 2, 1)], cam, vp);
    expect(m).toMatchObject({ projectId: "a", needs: 2, crashed: 1 });
    expect(m.x).toBeGreaterThan(vp.w / 2);
    expect(m.x).toBeLessThanOrEqual(vp.w - 22);
    expect(Math.abs(m.angle)).toBeLessThan(Math.PI / 2);
  });

  it("keeps a barely visible room as a marker", () => {
    expect(waypoints([room("a", 950, 100)], cam, vp)).toHaveLength(1);
  });

  it("pushes overlapping markers apart", () => {
    const [a, b] = waypoints(
      [room("a", 2000, 100), room("b", 2000, 120)],
      cam,
      vp,
    );
    expect(Math.abs(a.y - b.y)).toBeGreaterThanOrEqual(32);
  });

  it("backs up along the edge when the far end is taken", () => {
    const view = { w: 1200, h: 800 };
    const marks = waypoints(
      [room("a", 3000, 1900), room("b", 3440, 2100), room("c", 3000, 2300)],
      cam,
      view,
    );
    expect(marks).toHaveLength(3);
    expectApart(marks, view);
  });

  it("continues further inward when an edge is full", () => {
    const rooms = Array.from({ length: 30 }, (_, i) =>
      room(String(i), 3000, 100),
    );
    const marks = waypoints(rooms, cam, vp);
    expectApart(marks, vp);
    expect(new Set(marks.map((m) => m.x)).size).toBeGreaterThan(1);
  });

  it("still places every marker in a tiny viewport", () => {
    const rooms = [room("a", 2000, 0), room("b", 2000, 0), room("c", 0, 2000)];
    expect(waypoints(rooms, cam, { w: 50, h: 50 })).toHaveLength(3);
  });

  it("returns for a centred rect whose row is already full", () => {
    const view = { w: 200, h: 100 };
    const centred = { x: 0, y: 0, w: 200, h: 100 };
    const marks: EdgeMark[] = [];
    for (let i = 0; i < 3; i++)
      marks.push(edgeSpot(centred, { w: 170, h: 32 }, view, marks));
    expect(marks).toHaveLength(3);
  });

  it("keeps beacon-sized markers apart in the same corner", () => {
    const corner = { x: 3000, y: 1900, w: 200, h: 100 };
    const marks: EdgeMark[] = [];
    for (const size of [
      { w: 170, h: 32 },
      { w: 92, h: 40 },
      { w: 92, h: 40 },
      { w: 92, h: 40 },
    ])
      marks.push(edgeSpot(corner, size, vp, marks));
    expectApart(marks, vp);
  });
});
