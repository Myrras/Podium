import {
  memo,
  useEffect,
  useRef,
  useState,
  type CSSProperties,
  type DragEvent,
} from "react";
import type { JobId } from "../../ipc/jobs";
import { DESK_W, WALL_H, deskSpot } from "../../lib/floor/geometry";
import { deskKey } from "../../lib/floor/rooms";
import type { DeskModel, RoomModel } from "../../lib/floor/types";
import { asksYou } from "../../lib/jobs";
import { MOTION } from "../../lib/motion";
import { useLayoutStore } from "../../state/layoutStore";
import { reorderIds } from "../../state/projectStore";
import { Desk } from "./Desk";
import { JobBubble } from "./JobBubble";
import { JobDesk } from "./JobDesk";
import { JobLinks } from "./JobLinks";
import styles from "./Room.module.css";
import { RoomNameplate } from "./RoomNameplate";
import { RoomWall } from "./RoomWall";

/** The desks of finished jobs that just left, fading where they stood. */
function useLeaving(room: RoomModel) {
  const [last, setLast] = useState(room);
  const [leaving, setLeaving] = useState<
    { desk: DeskModel; at: { x: number; y: number } }[]
  >([]);
  if (last !== room) {
    setLast(room);
    // Neither the job nor its agent has a desk any more.
    const left = ({ job, process }: DeskModel) =>
      !!job &&
      !room.desks.some(
        (d) =>
          d.job?.id === job.id || (!!process && d.process?.id === process.id),
      );
    const gone = last.desks.flatMap((desk, i) =>
      left(desk) ? [{ desk, at: deskSpot(last.rect.w, i) }] : [],
    );
    if (gone.length > 0) setLeaving(gone);
  }
  useEffect(() => {
    if (leaving.length === 0) return;
    const timer = setTimeout(() => setLeaving([]), MOTION.base);
    return () => clearTimeout(timer);
  }, [leaving]);
  return leaving;
}

const askedAt = ({ job }: DeskModel) => Date.parse(job?.updatedAt ?? "");

/**
 * The job whose question bubble is open, at most one per room: the one the user
 * picked by its mark, else the one that waits longest. It stays open while
 * others come and go, so no button moves from under the pointer. Closing it
 * keeps the questions of that moment shut; a new one still opens by itself.
 */
function useOpenQuestion(desks: DeskModel[]) {
  const [picked, pick] = useState<JobId | null>(null);
  const [shut, setShut] = useState<string[]>([]);
  const asking = desks.filter((d) => asksYou(d.job));
  const open = asking.some((d) => d.job?.id === picked)
    ? picked
    : (asking
        .filter((d) => !shut.includes(asksYou(d.job)!))
        .sort((a, b) => askedAt(a) - askedAt(b))[0]?.job?.id ?? null);
  if (open !== picked) pick(open);
  const close = () => {
    setShut(asking.map((d) => asksYou(d.job)!));
    pick(null);
  };
  return [open, pick, close] as const;
}

export const Room = memo(function Room({ room }: { room: RoomModel }) {
  const { rect, project } = room;
  // The agent desk being dragged (from this room only) and the one it is over.
  const dragId = useRef<string | null>(null);
  const [overId, setOverId] = useState<string | null>(null);
  const leaving = useLeaving(room);
  const [question, openQuestion, closeQuestion] = useOpenQuestion(room.desks);
  const style = {
    left: rect.x,
    top: rect.y,
    width: rect.w,
    height: rect.h,
    "--pc": project.color ?? undefined,
    "--wall-h": `${WALL_H}px`,
    "--desk-w": `${DESK_W}px`,
  } as CSSProperties;

  const endDrag = () => {
    dragId.current = null;
    setOverId(null);
  };
  // The dragged desk takes the target's place: before it when moving left, after it when moving right.
  const drop = (target: string) => {
    const from = dragId.current;
    endDrag();
    if (!from || from === target) return;
    const ids = room.desks.map(deskKey);
    const to = ids.indexOf(target);
    const before = ids.indexOf(from) < to ? (ids[to + 1] ?? null) : ids[to];
    // A job's agent too, so the desk stays when the agent gets another job.
    const agentOf = new Map(room.desks.map((d) => [deskKey(d), d.process?.id]));
    useLayoutStore.getState().setFloorDeskOrder(
      project.root,
      reorderIds(ids, from, before).flatMap((id) => {
        const agent = agentOf.get(id);
        return agent && agent !== id ? [id, agent] : [id];
      }),
    );
  };
  const drag = (id: string) => ({
    draggable: true,
    "data-drop": (overId === id && dragId.current !== id) || undefined,
    onDragStart: (e: DragEvent) => {
      e.dataTransfer.effectAllowed = "move";
      dragId.current = id;
    },
    // Only a desk of this room accepts the drop.
    onDragOver: (e: DragEvent) => {
      if (!dragId.current) return;
      e.preventDefault();
      if (overId !== id) setOverId(id);
    },
    onDrop: (e: DragEvent) => {
      e.preventDefault();
      drop(id);
    },
    onDragEnd: endDrag,
  });

  return (
    <section
      className={styles.room}
      style={style}
      data-room={project.id}
      data-lit={room.lit}
      data-tinted={project.color ? "true" : "false"}
    >
      <div className={styles.plate}>
        <RoomNameplate room={room} />
      </div>
      <div className={styles.wall}>
        <RoomWall room={room} />
      </div>
      <JobLinks room={room} />
      <div className={styles.desks}>
        {room.desks.map((desk, i) => {
          const { job, process } = desk;
          const key = deskKey(desk);
          const shared = {
            variant: room.variants[key],
            drag: drag(key),
            children: job && asksYou(job) && (
              <JobBubble
                job={job}
                open={question === job.id}
                onOpen={() => openQuestion(job.id)}
                onClose={closeQuestion}
                room={rect}
                index={i}
                marks={room.marks}
              />
            ),
          };
          // The key is the job's: the agent takes over the desk where it stands.
          return (
            <div key={key} className={styles.desk}>
              {process ? (
                <Desk process={process} job={job} {...shared} />
              ) : (
                <JobDesk job={job} {...shared} />
              )}
            </div>
          );
        })}
        {room.terminals.map((p) => (
          <Desk key={p.id} process={p} />
        ))}
        {leaving.map(({ desk: { job, process }, at }) => (
          <div
            key={`leaving ${job!.id}`}
            className={styles.leaving}
            style={{ left: at.x - 1, top: at.y - 1 }}
            aria-hidden
            inert
          >
            {process ? (
              <Desk process={process} job={job} />
            ) : (
              <JobDesk job={job} />
            )}
          </div>
        ))}
      </div>
    </section>
  );
});
