/** Edge markers for focused agents whose desk is out of view; hover for a card, click to fly there. */

import { useLayoutEffect, useRef, useState, type FocusEvent } from "react";

import type { ProcessInfo, ProjectInfo } from "../../ipc/types";
import { type Beacon, beacons } from "../../lib/floor/beacons";
import { jumpTo } from "../../lib/floor/camera";
import { openProcess } from "../../lib/floor/menus";
import { deskState, useRooms } from "../../lib/floor/rooms";
import { waypoints } from "../../lib/floor/waypoints";
import { formatSince } from "../../lib/processStatus";
import { readViewportText } from "../../lib/terminalRegistry";
import { useProcessActivity } from "../../lib/useAgentActivity";
import { focusFloorMap } from "../../lib/useKeepFocus";
import { useNow } from "../../lib/useNow";
import { type FloorState, useFloorStore } from "../../state/floorStore";
import { useTodoStore } from "../../state/todoStore";
import { Bot } from "./Bot";
import styles from "./FocusBeacons.module.css";

const WORD = {
  working: "busy",
  needs: "needs input",
  idle: "idle",
  ended: "ended",
  crashed: "crashed",
} as const;

// Box-drawing-only lines (a TUI's frame) say nothing in a card.
const FRAME = /^[\s─-╿]*$/;

/** The last 3 lines with text on the agent's screen; none when its terminal never opened. */
function lastLines(text: string | null): string[] {
  return (text ?? "")
    .split("\n")
    .filter((l) => !FRAME.test(l))
    .slice(-3);
}

function place(layer: HTMLElement, marks: Beacon[], animate: boolean) {
  const els = new Map(
    [...layer.children].map((el) => [
      (el as HTMLElement).dataset.beacon,
      el as HTMLElement,
    ]),
  );
  const { w: W, h: H } = useFloorStore.getState().viewport;
  for (const m of marks) {
    const el = els.get(m.processId);
    if (!el) continue;
    // A marker that has no place yet appears there; it never slides in from the corner.
    el.toggleAttribute("data-animate", animate && !!el.style.transform);
    el.style.transform = `translate(${m.x}px, ${m.y}px)`;
    el.style.setProperty("--angle", `${m.angle}rad`);
    // The card opens toward the middle of the map.
    el.dataset.x = m.x < W / 2 ? "l" : "r";
    el.dataset.y = m.y < H / 2 ? "t" : "b";
  }
}

function BeaconMarker({
  process,
  project,
  variant,
}: {
  process: ProcessInfo;
  project: ProjectInfo;
  variant: number;
}) {
  const act = useProcessActivity(process.id);
  const now = useNow(act.sinceMs, 15_000);
  const [open, setOpen] = useState(false);
  const todo = useTodoStore((s) =>
    s.todosByProject[process.projectId]?.find(
      (t) => t.assignedAgent?.processId === process.id,
    ),
  );
  const state = deskState(process, act);
  const since = formatSince(act.sinceMs, now);
  const close = (e: FocusEvent) => {
    if (!e.currentTarget.contains(e.relatedTarget)) setOpen(false);
  };
  // Read on each render while open (activity re-renders it); never logged.
  const lines = open ? lastLines(readViewportText(process.id)) : [];

  return (
    <div
      className={styles.beacon}
      data-beacon={process.id}
      data-state={state}
      onMouseEnter={() => setOpen(true)}
      onMouseLeave={() => setOpen(false)}
      onFocus={() => setOpen(true)}
      onBlur={close}
    >
      <button
        type="button"
        className={styles.marker}
        aria-label={`${process.name}, ${WORD[state]}, off screen. Jump to desk`}
        onClick={(e) => {
          if (e.shiftKey) return openProcess(process.id);
          focusFloorMap();
          jumpTo(project.id);
        }}
      >
        <span className={styles.arrow} aria-hidden />
        <Bot
          color={process.color}
          state={state}
          seed={process.id}
          size={28}
          variant={variant}
        />
        <span className={styles.dot} aria-hidden />
        {since && <span className={styles.since}>{since}</span>}
      </button>
      {open && (
        <div className={styles.card}>
          <div className={styles.box}>
            <div className={styles.head}>
              <b>{process.name}</b>
              <button
                type="button"
                className={styles.close}
                aria-label={`Stop keeping ${process.name} in view`}
                onClick={() => {
                  focusFloorMap();
                  useFloorStore.getState().unfocus(process.id);
                }}
              >
                ×
              </button>
            </div>
            <div className={styles.meta}>
              {[project.name, todo?.text, process.worktree]
                .filter(Boolean)
                .join(" · ")}
            </div>
            {lines.length > 0 && (
              <pre className={styles.out}>{lines.join("\n")}</pre>
            )}
          </div>
        </div>
      )}
    </div>
  );
}

export function FocusBeacons() {
  const rooms = useRooms();
  const focused = useFloorStore((s) => s.focused);
  const layer = useRef<HTMLDivElement>(null);
  // As in FloorWaypoints: React renders the set, a pan moves the markers outside React.
  const [marks, setMarks] = useState<Beacon[]>([]);
  const last = useRef({ marks, animate: false, key: "" });

  useLayoutEffect(() => {
    const sync = ({ camera, viewport, animate }: FloorState) => {
      // Clear of the room waypoints, which sit on the same edges.
      const next = beacons(
        focused,
        rooms,
        camera,
        viewport,
        waypoints(rooms, camera, viewport),
      );
      const key = next.map((b) => b.processId).join();
      if (key !== last.current.key) setMarks(next);
      last.current = { marks: next, animate, key };
      place(layer.current!, next, animate);
    };
    sync(useFloorStore.getState());
    return useFloorStore.subscribe((s, p) => {
      if (s.camera !== p.camera || s.viewport !== p.viewport) sync(s);
    });
  }, [rooms, focused]);
  useLayoutEffect(() => {
    const { marks, animate } = last.current;
    place(layer.current!, marks, animate);
  }, [marks]);

  return (
    <div ref={layer} className={styles.layer}>
      {marks.map((m) => {
        // Rooms render before the effect drops a marker of a removed agent.
        const room = rooms.find((r) => r.project.id === m.projectId);
        const process = room?.agents.find((p) => p.id === m.processId);
        if (!room || !process) return null;
        return (
          <BeaconMarker
            key={m.processId}
            process={process}
            project={room.project}
            variant={room.variants[process.id] ?? 0}
          />
        );
      })}
    </div>
  );
}
