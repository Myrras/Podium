import {
  memo,
  useRef,
  useState,
  type CSSProperties,
  type DragEvent,
} from "react";
import type { ProcessId } from "../../ipc/types";
import { DESK_W, WALL_H } from "../../lib/floor/geometry";
import type { RoomModel } from "../../lib/floor/types";
import { useLayoutStore } from "../../state/layoutStore";
import { reorderIds } from "../../state/projectStore";
import { Desk } from "./Desk";
import styles from "./Room.module.css";
import { RoomNameplate } from "./RoomNameplate";
import { RoomWall } from "./RoomWall";

export const Room = memo(function Room({ room }: { room: RoomModel }) {
  const { rect, project } = room;
  // The agent desk being dragged (from this room only) and the one it is over.
  const dragId = useRef<ProcessId | null>(null);
  const [overId, setOverId] = useState<ProcessId | null>(null);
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
  const drop = (target: ProcessId) => {
    const from = dragId.current;
    endDrag();
    if (!from || from === target) return;
    const ids = room.agents.map((p) => p.id);
    const to = ids.indexOf(target);
    const before = ids.indexOf(from) < to ? (ids[to + 1] ?? null) : ids[to];
    useLayoutStore
      .getState()
      .setFloorDeskOrder(project.root, reorderIds(ids, from, before));
  };
  const drag = (id: ProcessId) => ({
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
      <div className={styles.desks}>
        {room.agents.map((p) => (
          <Desk
            key={p.id}
            process={p}
            variant={room.variants[p.id]}
            drag={drag(p.id)}
          />
        ))}
        {room.terminals.map((p) => (
          <Desk key={p.id} process={p} />
        ))}
      </div>
    </section>
  );
});
