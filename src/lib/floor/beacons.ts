import type { ProcessId, ProjectId } from "../../ipc/types";
import { DESK_H, DESK_W, WALL_H, toScreen } from "./geometry";
import type { Camera, Rect, RoomModel, Size } from "./types";
import { type EdgeMark, edgeSpot } from "./waypoints";

export interface Beacon extends EdgeMark {
  processId: ProcessId;
  projectId: ProjectId;
}

// shortcut: estimated like the waypoints (FocusBeacons.module.css .shift); measure if it drifts.
const MARKER = { w: 92, h: 40 };
// Room.module.css: 1px border, 8px padding and gap around the desks.
const PAD = 1 + 8;
const GAP = 8;

/** World rect of the room's agent desk at `index` (Room's flex-wrap row of desks). */
export function deskRect(room: RoomModel, index: number): Rect {
  const cols = Math.max(
    1,
    Math.floor((room.rect.w - PAD * 2 + GAP) / (DESK_W + GAP)),
  );
  return {
    x: room.rect.x + PAD + (index % cols) * (DESK_W + GAP),
    y: room.rect.y + 1 + WALL_H + 8 + Math.floor(index / cols) * (DESK_H + GAP),
    w: DESK_W,
    h: DESK_H,
  };
}

/**
 * Edge markers for the `focused` agents whose desk centre is out of view, in
 * focus order, clear of each other and of the `taken` markers (the waypoints).
 */
export function beacons(
  focused: ProcessId[],
  rooms: RoomModel[],
  camera: Camera,
  viewport: Size,
  taken: EdgeMark[] = [],
): Beacon[] {
  const { w: W, h: H } = viewport;
  // Not measured yet: everything would read as off screen.
  if (W <= 0 || H <= 0) return [];
  const placed = [...taken];
  const out: Beacon[] = [];
  for (const id of focused) {
    let index = -1;
    const room = rooms.find((r) => {
      index = r.agents.findIndex((p) => p.id === id);
      return index >= 0;
    });
    if (!room) continue;
    const r = toScreen(deskRect(room, index), camera);
    const cx = r.x + r.w / 2;
    const cy = r.y + r.h / 2;
    if (cx >= 0 && cx <= W && cy >= 0 && cy <= H) continue;
    const mark = edgeSpot(r, MARKER, viewport, placed);
    placed.push(mark);
    out.push({ ...mark, processId: id, projectId: room.project.id });
  }
  return out;
}
