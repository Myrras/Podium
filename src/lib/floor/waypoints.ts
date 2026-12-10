import type { ProjectId } from "../../ipc/types";
import type { Camera, Rect, RoomModel, Size } from "./types";
import { toScreen } from "./geometry";

/** A marker on the viewport edge: centre and size in viewport px, pointing at `angle`. */
export interface EdgeMark {
  x: number;
  y: number;
  w: number;
  h: number;
  angle: number;
}

export interface Waypoint extends EdgeMark {
  projectId: ProjectId;
  needs: number;
  crashed: number;
}

const INSET = 22;
const GAP = 8;
// shortcut: marker size is estimated (no DOM here), long names may overlap a little; measure if that matters.
const MARKER = { w: 170, h: 32 };

const clamp = (v: number, lo: number, hi: number) =>
  Math.max(lo, Math.min(hi, v));

/**
 * Where a marker of `size` for the screen rect `r` sits on the edge of `viewport`,
 * pushed along that edge clear of the `placed` markers.
 */
export function edgeSpot(
  r: Rect,
  size: Size,
  viewport: Size,
  placed: EdgeMark[],
): EdgeMark {
  const { w: W, h: H } = viewport;
  const hx = size.w / 2;
  const hy = size.h / 2;
  const dx = r.x + r.w / 2 - W / 2;
  const dy = r.y + r.h / 2 - H / 2;
  const k = Math.min(
    (W / 2 - INSET - hx) / (Math.abs(dx) || 1e-6),
    (H / 2 - INSET - hy) / (Math.abs(dy) || 1e-6),
  );
  const onSide = Math.abs(dx) * H > Math.abs(dy) * W;
  const loX = INSET + hx;
  const loY = INSET + hy;
  const hiX = Math.max(loX, W - INSET - hx);
  const hiY = Math.max(loY, H - INSET - hy);
  let x = clamp(W / 2 + dx * k, loX, hiX);
  let y = clamp(H / 2 + dy * k, loY, hiY);
  const overlaps = () =>
    placed.some(
      (q) =>
        Math.abs(x - q.x) < (size.w + q.w) / 2 + GAP &&
        Math.abs(y - q.y) < (size.h + q.h) / 2 + GAP,
    );
  // Push apart along the edge the marker sits on, then stop at the far end.
  while (overlaps()) {
    if (onSide) {
      y += size.h + GAP;
      if (y > hiY) break;
    } else {
      x += size.w + GAP;
      if (x > hiX) break;
    }
  }
  return {
    x: clamp(x, loX, hiX),
    y: clamp(y, loY, hiY),
    w: size.w,
    h: size.h,
    angle: Math.atan2(dy, dx),
  };
}

export function waypoints(
  rooms: RoomModel[],
  camera: Camera,
  viewport: Size,
): Waypoint[] {
  const { w: W, h: H } = viewport;
  const out: Waypoint[] = [];
  for (const room of rooms) {
    if (room.needs <= 0 && room.crashed <= 0) continue;
    const r = toScreen(room.rect, camera);
    const ox = Math.min(r.x + r.w, W) - Math.max(r.x, 0);
    const oy = Math.min(r.y + r.h, H) - Math.max(r.y, 0);
    if (ox > Math.min(140, r.w / 2) && oy > Math.min(140, r.h / 2)) continue;
    out.push({
      ...edgeSpot(r, MARKER, viewport, out),
      projectId: room.project.id,
      needs: room.needs,
      crashed: room.crashed,
    });
  }
  return out;
}
