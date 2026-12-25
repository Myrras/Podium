/**
 * A question to the user, above the desk that asks it: the "?" mark, and while
 * `open` the bubble with the answer buttons. Its desk holds it as a sibling of
 * the desk button, so a press here never drags the desk or opens the thread.
 */

import { useLayoutEffect, useRef, useState, type CSSProperties } from "react";

import type { JobSummary } from "../../ipc/jobs";
import {
  BUBBLE_Z,
  bubbleMaxW,
  bubbleSpot,
  deskSpot,
} from "../../lib/floor/geometry";
import type { Size } from "../../lib/floor/types";
import { useFloorStore } from "../../state/floorStore";
import { JobQuestion } from "../jobs/JobQuestion";
import styles from "./JobBubble.module.css";

export function JobBubble({
  job,
  open,
  onOpen,
  onClose,
  room,
  index,
  marks,
}: {
  job: JobSummary;
  open: boolean;
  /** Open this one instead of the room's other bubble. */
  onOpen: () => void;
  onClose: () => void;
  room: Size;
  /** The desk, among those of the room. */
  index: number;
  /** The room's desks with a "?" mark. */
  marks: number[];
}) {
  const readable = useFloorStore((s) => s.camera.z >= BUBBLE_Z);
  // The thread shows the same question.
  const threadOpen = useFloorStore((s) => s.jobId === job.id);
  const shown = open && readable && !threadOpen;
  /** Opened on the way to a click, which then keeps it open. */
  const passing = useRef(false);
  const onReach = () => {
    if (!shown) passing.current = true;
    onOpen();
  };
  return (
    <>
      <button
        type="button"
        className={styles.mark}
        aria-label={`Question: ${job.title}`}
        aria-expanded={shown}
        onMouseEnter={onReach}
        onFocus={onReach}
        // Hovering opens on entry only, so a click here closes for good.
        onClick={() => {
          const keep = passing.current;
          passing.current = false;
          if (shown) return keep ? undefined : onClose();
          onOpen();
          // Too far out for a bubble: the thread has the question too.
          if (!readable) useFloorStore.getState().openJob(job.id);
        }}
      >
        ?
      </button>
      {shown && <Bubble job={job} room={room} index={index} marks={marks} />}
    </>
  );
}

function Bubble({
  job,
  room,
  index,
  marks,
}: {
  job: JobSummary;
  room: Size;
  index: number;
  marks: number[];
}) {
  const box = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState<Size>({ w: 0, h: 0 });
  useLayoutEffect(() => {
    const el = box.current!;
    const body = el.firstElementChild as HTMLElement;
    const w = el.offsetWidth;
    // Its full height, also while it is cut to a small spot.
    const h = body.scrollHeight + el.offsetHeight - body.offsetHeight;
    if (w !== size.w || h !== size.h) setSize({ w, h });
  }, [job, room, size]);
  const spot = bubbleSpot(room, index, marks, size);
  const desk = deskSpot(room.w, index);
  return (
    <div
      ref={box}
      className={styles.bubble}
      role="group"
      aria-label={`Question: ${job.title}`}
      data-side={spot.side}
      data-no-pan
      style={
        {
          left: spot.x - desk.x,
          top: spot.y - desk.y,
          maxWidth: bubbleMaxW(room.w),
          "--max-h": size.h > spot.h ? `${spot.h - 3}px` : undefined,
          "--at-x": `${desk.x - spot.x}px`,
          "--at-y": `${desk.y - spot.y}px`,
        } as CSSProperties
      }
    >
      <div className={styles.body}>
        <JobQuestion
          job={job}
          compact
          onOpenThread={() => useFloorStore.getState().openJob(job.id)}
          onOpenTerminal={() =>
            useFloorStore.getState().openJob(job.id, "terminal")
          }
        />
      </div>
    </div>
  );
}
