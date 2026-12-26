import { describe, expect, it } from "vitest";
import type { ProcessId } from "../../ipc/types";
import { beacons, deskRect } from "./beacons";
import type { RoomModel } from "./types";

const room = (id: string, x: number, agents: string[]) =>
  ({
    project: { id },
    rect: { x, y: 0, w: 680, h: 600 },
    desks: agents.map((a) => ({ process: { id: a }, job: null })),
  }) as unknown as RoomModel;
const cam = { x: 0, y: 0, z: 1 };
const vp = { w: 1000, h: 600 };
const ids = (...a: string[]) => a as ProcessId[];

describe("beacons", () => {
  it("lays desks out in rows of the room's width", () => {
    const r = room("p", 0, []);
    expect(deskRect(r, 0)).toMatchObject({ x: 9, y: 89 });
    expect(deskRect(r, 4)).toMatchObject({ x: 9, y: 89 + 172 + 8 });
  });

  it("skips desks in view, unfocused agents and an unmeasured viewport", () => {
    const rooms = [room("p", 0, ["a", "b"]), room("q", 3000, ["c"])];
    expect(beacons(ids("a", "b"), rooms, cam, vp)).toEqual([]);
    expect(beacons(ids("c"), rooms, cam, { w: 0, h: 0 })).toEqual([]);
    const [m] = beacons(ids("c"), rooms, cam, vp);
    expect(m).toMatchObject({ processId: "c", projectId: "q" });
    expect(m.x).toBeGreaterThan(vp.w / 2);
  });

  it("stacks beacons on the same edge", () => {
    const rooms = [room("q", 3000, ["c", "d"])];
    const [a, b] = beacons(ids("c", "d"), rooms, cam, vp);
    expect(Math.abs(a.y - b.y)).toBeGreaterThanOrEqual(40);
  });
});
