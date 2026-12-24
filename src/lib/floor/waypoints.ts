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
 * moved along that edge, then inward, clear of the `placed` markers.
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
  const x = clamp(W / 2 + dx * k, loX, hiX);
  const y = clamp(H / 2 + dy * k, loY, hiY);
  const free = (p: { x: number; y: number }) =>
    !placed.some(
      (q) =>
        Math.abs(p.x - q.x) < (size.w + q.w) / 2 + GAP &&
        Math.abs(p.y - q.y) < (size.h + q.h) / 2 + GAP,
    );
  // "along" runs on the edge the marker sits on, "across" from that edge inward.
  const [start, lo, hi, step] = onSide
    ? [y, loY, hiY, size.h + GAP]
    : [x, loX, hiX, size.w + GAP];
  const [edge, min, max, depth, mid, out] = onSide
    ? [x, loX, hiX, size.w + GAP, W / 2, Math.sign(dx) || 1]
    : [y, loY, hiY, size.h + GAP, H / 2, Math.sign(dy) || 1];
  const at = (along: number, across: number) =>
    onSide ? { x: across, y: along } : { x: along, y: across };
  /** First free spot on a row: forward to the far end, then back to the near end. */
  const search = (across: number) => {
    for (const [dir, end] of [
      [1, hi],
      [-1, lo],
    ]) {
      for (let v = start; ; v += dir * step) {
        const p = at(clamp(v, lo, hi), across);
        if (free(p)) return p;
        if (dir * (v - end) >= 0) break;
      }
    }
  };
  let across = edge;
  let spot: { x: number; y: number } | undefined;
  do {
    spot = search(across);
    across -= out * depth;
  } while (
    !spot &&
    across >= min &&
    across <= max &&
    (across - mid) * out >= 0
  );
  return {
    ...(spot ?? at(hi, edge)),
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
