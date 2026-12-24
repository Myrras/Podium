/**
 * A paper that flies from the front desk to a room when a job gets its project.
 * Sits over the map (not in the world layer), so its target is computed from the
 * room's rectangle and the camera when it takes off.
 */

import {
  useEffect,
  useRef,
  useState,
  type CSSProperties,
  type RefObject,
} from "react";

import type { JobId } from "../../ipc/jobs";
import { toScreen } from "../../lib/floor/geometry";
import { useRooms } from "../../lib/floor/rooms";
import { noteSheet } from "../../lib/floor/sprites";
import type { Camera, Rect, Size } from "../../lib/floor/types";
import { edgeSpot } from "../../lib/floor/waypoints";
import { MOTION, prefersReducedMotion } from "../../lib/motion";
import { useFloorStore } from "../../state/floorStore";
import { useJobStore } from "../../state/jobStore";
import styles from "./PaperFlight.module.css";

const PAPER = 32;
const MAX_FLIGHTS = 5;
/** Mirrors the animation in PaperFlight.module.css (--dur-4 + --dur-3). */
export const FLIGHT_MS = MOTION.slow + MOTION.base;

interface Flight {
  id: JobId;
  from: [number, number];
  to: [number, number];
}

/** The middle of what shows of the room; off screen, the edge its marker is on. */
function landing(room: Rect, camera: Camera, viewport: Size): [number, number] {
  const r = toScreen(room, camera);
  const x0 = Math.max(r.x, 0);
  const y0 = Math.max(r.y, 0);
  const x1 = Math.min(r.x + r.w, viewport.w);
  const y1 = Math.min(r.y + r.h, viewport.h);
  if (x1 > x0 && y1 > y0) return [(x0 + x1) / 2, (y0 + y1) / 2];
  const spot = edgeSpot(r, { w: PAPER, h: PAPER }, viewport, []);
  return [spot.x, spot.y];
}

export function PaperFlight({ from }: { from: RefObject<HTMLElement | null> }) {
  const jobs = useJobStore((s) => s.jobs);
  const rooms = useRooms();
  const [flights, setFlights] = useState<Flight[]>([]);
  // Jobs older than this were there when the floor opened, however late they load.
  const [openedAt] = useState(() => Date.now());
  const flown = useRef(new Set<JobId>());
  const timers = useRef(new Set<number>());

  useEffect(() => {
    const pending = timers.current;
    return () => pending.forEach((t) => window.clearTimeout(t));
  }, []);

  useEffect(() => {
    const desk = from.current;
    const { camera, viewport } = useFloorStore.getState();
    if (!desk || !viewport.w) return;
    for (const job of Object.values(jobs)) {
      const root = job.project?.root;
      if (!root || flown.current.has(job.id)) continue;
      if (Date.parse(job.createdAt) < openedAt) continue;
      // Not there yet (the project is still opening): try again with the rooms.
      const room = rooms.find((r) => r.project.root === root);
      if (!room) continue;
      flown.current.add(job.id);
      if (prefersReducedMotion() || timers.current.size >= MAX_FLIGHTS)
        continue;
      const flight: Flight = {
        id: job.id,
        // The house bot on the desk.
        from: [desk.offsetLeft + 36, desk.offsetTop + 32],
        to: landing(room.rect, camera, viewport),
      };
      setFlights((all) => [...all, flight]);
      const timer = window.setTimeout(() => {
        timers.current.delete(timer);
        setFlights((all) => all.filter((f) => f !== flight));
      }, FLIGHT_MS);
      timers.current.add(timer);
    }
  }, [jobs, rooms, from, openedAt]);

  const at = ([x, y]: [number, number]) =>
    `translate(${x - PAPER / 2}px, ${y - PAPER / 2}px)`;
  return (
    <div aria-hidden="true">
      {flights.map((f) => (
        <i
          key={f.id}
          className={styles.paper}
          data-paper={f.id}
          style={
            {
              "--from": at(f.from),
              "--to": at(f.to),
              backgroundImage: noteSheet(),
            } as CSSProperties
          }
        />
      ))}
    </div>
  );
}
