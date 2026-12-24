/** The ⋯ menu of a room's nameplate: rename, colour, board, reload, remove. Worktrees have their own nameplate button. */
import { useCallback, useEffect, useRef, useState } from "react";

import type { ProjectId } from "../../ipc/types";
import { themeAccentHex } from "../../lib/color";
import { commitProjectName } from "../../lib/projectName";
import { useFloorStore } from "../../state/floorStore";
import { useLayoutStore } from "../../state/layoutStore";
import { useProjectStore } from "../../state/projectStore";
import { useThemeStore } from "../../state/themeStore";
import { followCamera } from "../../lib/floor/follow";
import { Popover } from "../Popover";
import styles from "./ProjectMenuPopover.module.css";

export function ProjectMenuPopover({
  projectId,
  anchor,
}: {
  projectId: ProjectId;
  itemId: string | null;
  anchor: HTMLElement | null;
}) {
  const project = useProjectStore((s) =>
    s.projects.find((p) => p.id === projectId),
  );
  const { setProjectColor, closeProject, reloadProjectConfig } =
    useProjectStore.getState();
  const themeMode = useThemeStore((s) => s.mode);
  const { closePopover } = useFloorStore.getState();

  // The name being edited; null shows the store's name (after a save too, so a
  // blanked name shows the folder or config name again).
  const [draft, setDraft] = useState<string | null>(null);
  const [confirmRemove, setConfirmRemove] = useState(false);
  // An edited name not yet saved, null once saved: each edit saves at most once.
  const pendingName = useRef<string | null>(null);
  const rename = () => {
    const next = pendingName.current;
    pendingName.current = null;
    const current = useProjectStore
      .getState()
      .projects.find((p) => p.id === projectId);
    if (next === null || !current) return;
    void commitProjectName(current, next).finally(() => {
      if (pendingName.current === null) setDraft(null);
    });
  };
  // Remove project drops an unsaved name: no rename for a project being removed.
  const cancelRename = () => {
    pendingName.current = null;
    setDraft(null);
  };

  // Commit on the native `change` event: React's onChange fires on every drag tick.
  // One input stays mounted: WebKit's open colour panel belongs to it, so the colour is set by ref.
  const color = project?.color ?? null;
  const shown = color ?? themeAccentHex(themeMode);
  const colorNow = useRef(color);
  colorNow.current = color;
  const colorEl = useRef<HTMLInputElement | null>(null);
  useEffect(() => {
    if (colorEl.current) colorEl.current.value = shown;
  }, [shown]);
  const colorInput = useCallback(
    (el: HTMLInputElement | null) => {
      colorEl.current = el;
      if (!el) return;
      const commit = () => {
        if (el.value !== colorNow.current)
          void setProjectColor(projectId, el.value);
      };
      el.addEventListener("change", commit);
      return () => el.removeEventListener("change", commit);
    },
    [projectId, setProjectColor],
  );

  if (!project) return null;
  const close = closePopover;
  return (
    <Popover
      follow={followCamera}
      anchor={anchor}
      title={project.name}
      onClose={close}
    >
      <div className={styles.menu}>
        <label className={styles.row}>
          <span>Name</span>
          <input
            type="text"
            aria-label="Project name"
            value={draft ?? project.name}
            onChange={(e) => {
              setDraft(e.target.value);
              pendingName.current = e.target.value;
            }}
            onBlur={rename}
            onKeyDown={(e) => {
              // To the popover, not <body>, so Esc still closes it; the blur saves.
              if (e.key === "Enter")
                e.currentTarget
                  .closest<HTMLElement>('[tabindex="-1"]')
                  ?.focus({ preventScroll: true });
            }}
          />
        </label>
        <div className={styles.row}>
          <label className={styles.row}>
            <span>Colour</span>
            <input
              ref={colorInput}
              type="color"
              className={styles.colorInput}
              aria-label="Project colour"
              defaultValue={shown}
            />
          </label>
          {project.color && (
            <button
              type="button"
              className="ghost"
              onClick={() => void setProjectColor(projectId, null)}
            >
              No colour
            </button>
          )}
        </div>
        {project.sections.issues && (
          <button
            type="button"
            className="ghost"
            onClick={() => {
              useLayoutStore.getState().openBoardInWorkArea(projectId);
              close();
            }}
          >
            Git board
          </button>
        )}
        {project.configError && (
          <p className={styles.error} role="alert">
            {project.configError}
          </p>
        )}
        <button
          type="button"
          className="ghost"
          onClick={() => void reloadProjectConfig(projectId)}
        >
          Reload podium.yml
        </button>
        {confirmRemove ? (
          <div className={styles.confirm}>
            <span>{`Remove ${project.name} from Podium? The folder stays on disk.`}</span>
            <div className={styles.row}>
              <button
                type="button"
                className={styles.danger}
                onClick={() => {
                  close();
                  void closeProject(projectId);
                }}
              >
                Remove
              </button>
              <button
                type="button"
                className="ghost"
                onClick={() => setConfirmRemove(false)}
              >
                Keep
              </button>
            </div>
          </div>
        ) : (
          <button
            type="button"
            className={`ghost ${styles.danger}`}
            // Before the name field's blur, which would save it.
            onMouseDown={cancelRename}
            onClick={() => {
              cancelRename();
              setConfirmRemove(true);
            }}
          >
            Remove project
          </button>
        )}
      </div>
    </Popover>
  );
}
