import type { MenuItem } from "../ContextMenu";
import type { ProcessInfo } from "../../ipc/types";
import { processMenu, scratchpadMenu, todoMenu } from "../../lib/floor/menus";
import { type PillState, pillState } from "../../lib/processStatus";
import { useProcessActivity } from "../../lib/useAgentActivity";
import { followCamera } from "../../lib/floor/follow";
import { useContextMenu } from "../../lib/useContextMenu";
import { OFFICE, type RoomModel } from "../../lib/floor/types";
import { UNTRACKED_ACTIVITY } from "../../state/agentActivityStore";
import { useFloorStore } from "../../state/floorStore";
import { useScratchpadStore } from "../../state/scratchpadStore";
import { openTodos, useTodoStore } from "../../state/todoStore";
import styles from "./RoomWall.module.css";

const NO_ITEMS: never[] = [];

// A service's rack light, from its pill: any running pill is "up".
const LIGHT: Partial<Record<PillState, "crashed" | "exited" | "off">> = {
  crashed: "crashed",
  exited: "exited",
  stopping: "off",
  notStarted: "off",
};
const lightOf = (p: ProcessInfo) =>
  LIGHT[pillState(p.status, "service", UNTRACKED_ACTIVITY)] ?? "up";

const more = (n: number, max: number) =>
  n > max ? <em className={styles.more}>+{n - max}</em> : null;

type OpenMenu = (e: React.MouseEvent, items: MenuItem[]) => void;

function Light({
  service,
  onMenu,
}: {
  service: ProcessInfo;
  onMenu: OpenMenu;
}) {
  const activity = useProcessActivity(service.id);
  return (
    <i
      data-light={lightOf(service)}
      onContextMenu={(e) => onMenu(e, processMenu(service, activity))}
    />
  );
}

export function RoomWall({ room }: { room: RoomModel }) {
  const { project, services } = room;
  const openPopover = useFloorStore((s) => s.openPopover);
  // Only this room's open fixture kind: other rooms' popovers don't re-render it.
  const openKind = useFloorStore((s) =>
    s.popover?.projectId === project.id ? s.popover.kind : null,
  );
  const todos = useTodoStore((s) => s.todosByProject[project.id] ?? NO_ITEMS);
  const pads = useScratchpadStore(
    (s) => s.scratchpadsByProject[project.id] ?? NO_ITEMS,
  );
  const notes = openTodos(todos);
  const { open: onMenu, element: menu } = useContextMenu(followCamera);
  const isCrashed = (p: ProcessInfo) => lightOf(p) === "crashed";
  const sorted = [...services].sort(
    (a, b) => Number(isCrashed(b)) - Number(isCrashed(a)),
  );
  const crashed = services.some(isCrashed);

  const fixture = (
    kind: "todos" | "scratchpads" | "services" | "commands",
    title: string,
    n: number | null,
    art: React.ReactNode,
  ) => (
    <button
      type="button"
      className={styles.fx}
      data-fixture={`${project.id}:${kind}`}
      data-on={openKind === kind}
      aria-label={`${title} of ${project.name}${n === null ? "" : `, ${n}`}`}
      onClick={() => openPopover({ projectId: project.id, kind, itemId: null })}
    >
      {art}
      <span className={styles.label}>
        {title} {n !== null && <b>{n}</b>}
      </span>
    </button>
  );

  return (
    <div className={styles.wall}>
      {project === OFFICE && (
        <span className={styles.sign}>Jobs without a project</span>
      )}
      {project.sections.todos &&
        fixture(
          "todos",
          "To-dos",
          notes.length,
          <span className={styles.board}>
            {notes.slice(0, 8).map((t) => {
              const a = t.assignedAgent;
              return (
                <i
                  key={t.id}
                  data-note=""
                  onContextMenu={(e) => onMenu(e, todoMenu(project.id, t))}
                  data-hollow={!!a && !a.active}
                  style={
                    a?.color
                      ? ({ "--note": a.color } as React.CSSProperties)
                      : undefined
                  }
                />
              );
            })}
            {more(notes.length, 8)}
          </span>,
        )}
      {project.sections.scratchpads &&
        fixture(
          "scratchpads",
          "Scratchpads",
          pads.length,
          <span className={styles.books}>
            {pads.slice(0, 4).map((p) => (
              <i
                key={p.id}
                data-book=""
                onContextMenu={(e) => onMenu(e, scratchpadMenu(project.id, p))}
              />
            ))}
            {more(pads.length, 4)}
          </span>,
        )}
      {project.sections.terminals &&
        fixture(
          "commands",
          "Commands",
          null,
          <span className={styles.toolbox} aria-hidden="true" />,
        )}
      {services.length > 0 &&
        fixture(
          "services",
          "Services",
          services.length,
          <>
            <span className={styles.rack}>
              {sorted.slice(0, 3).map((sv) => (
                <Light key={sv.id} service={sv} onMenu={onMenu} />
              ))}
              {more(services.length, 3)}
            </span>
            {crashed && (
              <span className={styles.bang} aria-hidden="true">
                !
              </span>
            )}
          </>,
        )}
      {menu}
    </div>
  );
}
