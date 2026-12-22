/**
 * The nameplate's worktrees popover: one row per worktree with its actions as
 * icons (open its agent, terminal, run a command, remove). The command icon
 * opens the room's commands scoped to that worktree (`itemId` = its name).
 */
import { useEffect, useRef, useState } from "react";

import type { ProjectId, WorktreeInfo } from "../../ipc/types";
import { followCamera } from "../../lib/floor/follow";
import { openProcess } from "../../lib/floor/menus";
import { newTerminal } from "../../lib/terminals";
import { dirtyWorktreeQuestion, removeWorktree } from "../../lib/worktrees";
import { useFloorStore } from "../../state/floorStore";
import { useProcessStore } from "../../state/processStore";
import { useProjectStore } from "../../state/projectStore";
import { useWorktreeStore } from "../../state/worktreeStore";
import {
  AgentIcon,
  DeleteIcon,
  RestartIcon,
  RunIcon,
  TerminalIcon,
} from "../icons";
import { Popover, PopoverSlot } from "../Popover";
import { CommandsFixturePopover } from "./CommandsFixturePopover";
import menuStyles from "./ProjectMenuPopover.module.css";
import styles from "./WorktreesPopover.module.css";

export function WorktreesPopover({
  projectId,
  itemId,
  anchor,
}: {
  projectId: ProjectId;
  itemId: string | null;
  anchor: HTMLElement | null;
}) {
  const project = useProjectStore((s) =>
    s.projects.find((p) => p.id === projectId),
  );
  const worktrees = useWorktreeStore((s) => s.worktreesByProject[projectId]);
  const processes = useProcessStore((s) => s.processes);
  const refresh = useWorktreeStore((s) => s.refresh);
  const { closePopover, setPopoverItem } = useFloorStore.getState();
  const [reloading, setReloading] = useState(false);

  // The worktree awaiting a "discard changes" answer, and how to give it.
  const [dirty, setDirty] = useState<string | null>(null);
  const pendingAnswer = useRef<((discard: boolean) => void) | null>(null);
  // The current removal's token. A newer removal, the commands view or a close
  // voids it: a dirty-worktree question that arrives later is answered "keep"
  // at once and shows nothing.
  const removal = useRef<object | null>(null);
  const [removing, setRemoving] = useState<string | null>(null);
  // Leaving the view answers "keep", so removeWorktree never hangs.
  useEffect(
    () => () => {
      removal.current = null;
      pendingAnswer.current?.(false);
      pendingAnswer.current = null;
      setDirty(null);
      setRemoving(null);
    },
    [itemId],
  );

  if (!project) return null;
  const wt = itemId ? worktrees?.find((w) => w.name === itemId) : undefined;
  if (wt)
    return (
      <CommandsFixturePopover
        projectId={projectId}
        itemId={null}
        anchor={anchor}
        worktree={wt}
        onBack={() => setPopoverItem(null)}
      />
    );

  const agentOf = (w: WorktreeInfo) =>
    processes.find(
      (p) =>
        p.projectId === projectId &&
        p.kind.kind === "agent" &&
        p.worktree === w.name,
    );
  // Asks inline; the buttons resolve it.
  const confirmForce = (name: string) =>
    new Promise<boolean>((resolve) => {
      setRemoving(null);
      pendingAnswer.current?.(false);
      pendingAnswer.current = resolve;
      setDirty(name);
    });
  const answer = (discard: boolean, name: string) => {
    pendingAnswer.current?.(discard);
    pendingAnswer.current = null;
    setDirty(null);
    if (discard) setRemoving(name);
  };
  // Same action as the sidebar's refresh; the store handles errors.
  const reload = async () => {
    setReloading(true);
    try {
      await refresh(projectId);
    } finally {
      setReloading(false);
    }
  };
  const remove = async (name: string) => {
    if (removing === name) return;
    // A question still open for another worktree is answered "keep".
    pendingAnswer.current?.(false);
    pendingAnswer.current = null;
    setDirty(null);
    const token = {};
    removal.current = token;
    const current = () => removal.current === token;
    setRemoving(name);
    try {
      await removeWorktree(projectId, name, (n) =>
        current() ? confirmForce(n) : Promise.resolve(false),
      );
    } finally {
      if (current()) setRemoving(null);
    }
  };

  return (
    <Popover
      follow={followCamera}
      anchor={anchor}
      title="Worktrees"
      onClose={closePopover}
    >
      <PopoverSlot name="header">
        <button
          type="button"
          className="ghost"
          aria-label="Reload worktrees"
          title="Reload worktrees"
          disabled={reloading}
          onClick={() => void reload()}
        >
          <RestartIcon />
        </button>
      </PopoverSlot>
      {!worktrees?.length ? (
        <p className={styles.empty}>No worktrees.</p>
      ) : (
        <ul className={styles.list}>
          {worktrees.map((w) => {
            const agent = agentOf(w);
            return (
              <li key={w.name}>
                <div className={styles.row}>
                  <span className={styles.name} title={w.name}>
                    {w.name}
                  </span>
                  <span className={menuStyles.sub}>
                    {agent?.name ?? "Free"}
                  </span>
                  {agent && (
                    <button
                      type="button"
                      className="ghost"
                      aria-label={`Open the agent in ${w.name}`}
                      title="Open the agent"
                      onClick={() => openProcess(agent.id)}
                    >
                      <AgentIcon />
                    </button>
                  )}
                  {/* With terminals off the terminal would get no desk and never show. */}
                  {project.sections.terminals && (
                    <button
                      type="button"
                      className="ghost"
                      aria-label={`Open a terminal in ${w.name}`}
                      title="Open a terminal here"
                      onClick={() => {
                        void newTerminal(project, w).then(
                          (id) =>
                            id && useFloorStore.getState().openTerminal(id),
                        );
                        closePopover();
                      }}
                    >
                      <TerminalIcon />
                    </button>
                  )}
                  <button
                    type="button"
                    className="ghost"
                    aria-label={`Run a command in ${w.name}`}
                    title="Run a command here"
                    onClick={() => setPopoverItem(w.name)}
                  >
                    <RunIcon />
                  </button>
                  {!w.inUse && (
                    <button
                      type="button"
                      className={`ghost ${menuStyles.danger}`}
                      aria-label={`Remove worktree ${w.name}`}
                      title="Remove worktree"
                      disabled={removing === w.name || dirty === w.name}
                      onClick={() => void remove(w.name)}
                    >
                      <DeleteIcon />
                    </button>
                  )}
                </div>
                {dirty === w.name && (
                  <div className={menuStyles.confirm}>
                    <span>{dirtyWorktreeQuestion(w.name)}</span>
                    <div className={menuStyles.row}>
                      <button
                        type="button"
                        className={menuStyles.danger}
                        disabled={removing === w.name}
                        onClick={() => answer(true, w.name)}
                      >
                        Discard and remove
                      </button>
                      <button
                        type="button"
                        className="ghost"
                        onClick={() => answer(false, w.name)}
                      >
                        Keep
                      </button>
                    </div>
                  </div>
                )}
              </li>
            );
          })}
        </ul>
      )}
    </Popover>
  );
}
