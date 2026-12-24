/**
 * The terminal of a desk (or an assistant sub-agent) in an overlay over the
 * floor. Not `Modal`: Esc must reach the terminal (Claude Code uses it), and
 * the card may not scale, which would break xterm's mouse mapping.
 */

import { useEffect, useRef, useState } from "react";
import type { MouseEvent, ReactNode } from "react";
import { createPortal } from "react-dom";

import type { ProcessInfo } from "../../ipc/types";
import { isActive, pillState } from "../../lib/processStatus";
import { subagentProcess } from "../../lib/subagents";
import { focusTerminal } from "../../lib/terminalRegistry";
import { useKeepFocus, useReturnFocus } from "../../lib/useKeepFocus";
import {
  UNTRACKED_ACTIVITY,
  useAgentActivityStore,
} from "../../state/agentActivityStore";
import { useAssistantStore } from "../../state/assistantStore";
import { useSavedSize } from "../../lib/useSavedSize";
import { useFloorStore } from "../../state/floorStore";
import { useLayoutStore } from "../../state/layoutStore";
import { useProcessStore } from "../../state/processStore";
import { useProjectStore } from "../../state/projectStore";
import {
  closeConfirm,
  closeProcess,
  openProcess,
  stopConfirm,
  stopIfRunning,
} from "../../lib/floor/menus";
import {
  CircleStopIcon,
  CloseIcon,
  NextIcon,
  RestartIcon,
  RunIcon,
} from "../icons";
import { blurWithin } from "../Popover";
import { TerminalPane } from "../TerminalPane";
import { trapTab } from "./trapTab";
import styles from "./FloorTerminalModal.module.css";

export function FloorTerminalModal() {
  const terminalId = useFloorStore((s) => s.terminalId);
  const closeTerminal = useFloorStore((s) => s.closeTerminal);
  const openSubagentId = useLayoutStore((s) => s.openSubagent);
  const clearOpenSubagent = useLayoutStore((s) => s.clearOpenSubagent);
  const subagent = useAssistantStore(
    (s) => s.subagents.find((a) => a.id === openSubagentId) ?? null,
  );
  const process = useProcessStore(
    (s) => s.processes.find((p) => p.id === terminalId) ?? null,
  );
  const renameProcess = useProcessStore((s) => s.renameProcess);
  const startProcess = useProcessStore((s) => s.startProcess);
  const restartProcess = useProcessStore((s) => s.restartProcess);
  const [confirm, setConfirm] = useState<Confirm | null>(null);
  const overlay = useRef<HTMLDivElement>(null);
  const sized = useSavedSize("terminal");
  const [cardRef, release] = useKeepFocus(sized);
  // A question about one process never carries over to the next one shown.
  const [askedFor, setAskedFor] = useState({ terminalId, openSubagentId });
  if (
    askedFor.terminalId !== terminalId ||
    askedFor.openSubagentId !== openSubagentId
  ) {
    setAskedFor({ terminalId, openSubagentId });
    setConfirm(null);
  }

  // The process was removed elsewhere (or the sub-agent expired): close.
  useEffect(() => {
    if (openSubagentId !== null && subagent === null) clearOpenSubagent();
  }, [openSubagentId, subagent, clearOpenSubagent]);
  useEffect(() => {
    if (terminalId !== null && process === null) closeTerminal();
  }, [terminalId, process, closeTerminal]);

  const shown = subagent ? subagentProcess(subagent) : process;
  useReturnFocus(!!shown, "[data-floor-map]");
  if (!shown) return null;
  // Blur first: the rename field's onBlur commit runs before it unmounts.
  const close = () => {
    release();
    blurWithin(overlay.current);
    (subagent ? clearOpenSubagent : closeTerminal)();
  };

  const rename = (name: string | null) => {
    // The store cannot clear a name: a blank one keeps the current name.
    if (name !== null) void renameProcess(shown.id, name);
  };
  const actions = subagent ? null : processActions(shown);
  // Services and sub-agents cannot be closed here: × only hides them.
  const closeKind = subagent ? null : shown.kind.kind;
  const closing = closeKind === "agent" || closeKind === "terminal";
  const closeLabel = closeKind === "agent" ? "Close agent" : "Close terminal";
  const closeNow = () => closeProcess(shown.id);

  return createPortal(
    <div
      ref={overlay}
      className={styles.overlay}
      role="presentation"
      onMouseDown={(e) => {
        if (e.target !== e.currentTarget) return;
        // The press would move focus to <body> after the opener got it back.
        e.preventDefault();
        close();
      }}
    >
      <div
        ref={cardRef}
        className={styles.card}
        role="dialog"
        aria-modal="true"
        aria-label={shown.name}
        tabIndex={-1}
        onKeyDown={trapTab}
      >
        <TerminalPane
          key={shown.id}
          process={shown}
          leading={actions?.lifecycle}
          trailing={
            <>
              {actions?.process && (
                <>
                  <span className={styles.group}>{actions.process}</span>
                  <span className={styles.divider} aria-hidden="true" />
                </>
              )}
              {!subagent && <NextNeedsYou currentId={shown.id} />}
              <IconButton
                className={styles.hide}
                label={closing ? closeLabel : `Hide ${shown.name}`}
                title={
                  closing
                    ? `${closeLabel} (Shift: no confirmation)`
                    : "Hide (keeps running)"
                }
                onClick={(e) => {
                  if (!closing) close();
                  else if (e.shiftKey) closeNow();
                  else setConfirm({ ...closeConfirm(shown), run: closeNow });
                }}
              >
                <CloseIcon />
              </IconButton>
            </>
          }
          // A service's name is owned by podium.yml.
          onRename={closing ? rename : undefined}
          hideActions={!subagent}
        />
        {confirm && (
          <ConfirmDialog
            {...confirm}
            processId={shown.id}
            onCancel={() => setConfirm(null)}
          />
        )}
      </div>
    </div>,
    document.body,
  );

  /**
   * Stop while active, else Resume (agents) or Start; Restart for running
   * terminals and services.
   */
  function processActions(p: ProcessInfo): {
    lifecycle: ReactNode;
    process: ReactNode;
  } {
    const kind = p.kind.kind;
    const active = isActive(p.status);
    const start = kind === "agent" ? "Resume" : "Start";
    const restart = active && kind !== "agent";
    return {
      lifecycle: active ? (
        <IconButton
          label={`Stop ${p.name}`}
          title="Stop"
          onClick={() =>
            setConfirm({
              ...stopConfirm(p),
              run: () => stopIfRunning(p.id),
            })
          }
        >
          <CircleStopIcon />
        </IconButton>
      ) : (
        <IconButton
          label={`${start} ${p.name}`}
          title={start}
          onClick={() => void startProcess(p.id)}
        >
          <RunIcon />
        </IconButton>
      ),
      process: restart && (
        <>
          {restart && (
            <IconButton
              label={`Restart ${p.name}`}
              title="Restart"
              onClick={() => void restartProcess(p.id)}
            >
              <RestartIcon />
            </IconButton>
          )}
        </>
      ),
    };
  }
}

type Confirm = { title: string; body: string; action: string; run: () => void };

function IconButton({
  label,
  title,
  onClick,
  className = "",
  children,
}: {
  label: string;
  title: string;
  onClick: (e: MouseEvent) => void;
  className?: string;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      className={`${styles.iconBtn} ${className}`}
      aria-label={label}
      title={title}
      onClick={onClick}
    >
      {children}
    </button>
  );
}

/**
 * Asks before a destructive action, inside the card. Not `Modal`: that one
 * closes on Esc through a document listener. Esc here only cancels.
 */
function ConfirmDialog({
  title,
  body,
  action,
  run,
  processId,
  onCancel,
}: Confirm & { processId: string; onCancel: () => void }) {
  const cancelRef = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    cancelRef.current?.focus();
    // No-op when the whole modal or its pane is gone.
    return () => focusTerminal(processId);
  }, [processId]);

  return (
    <div className={styles.scrim}>
      <div
        className={styles.confirm}
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="floor-confirm-title"
        aria-describedby="floor-confirm-body"
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            e.preventDefault();
            e.stopPropagation();
            onCancel();
          } else if (e.key === "Tab") {
            trapTab(e);
            // The card's own trap must not move focus out of the dialog.
            e.stopPropagation();
          }
        }}
      >
        <h2 id="floor-confirm-title" className={styles.confirmTitle}>
          {title}
        </h2>
        <p id="floor-confirm-body" className={styles.confirmBody}>
          {body}
        </p>
        <div className={styles.confirmActions}>
          <button ref={cancelRef} type="button" onClick={onCancel}>
            Cancel
          </button>
          <button
            type="button"
            className="danger"
            onClick={() => {
              onCancel();
              run();
            }}
          >
            {action}
          </button>
        </div>
      </div>
    </div>
  );
}

/** "Next that needs you": the next waiting agent or terminal after this one, wrapping round. */
function NextNeedsYou({ currentId }: { currentId: string }) {
  const processes = useProcessStore((s) => s.processes);
  const details = useAgentActivityStore((s) => s.details);
  const projects = useProjectStore((s) => s.projects);

  const at = processes.findIndex((p) => p.id === currentId);
  const ordered = [...processes.slice(at + 1), ...processes.slice(0, at + 1)];
  const next = ordered.find(
    (p) =>
      p.id !== currentId &&
      // A terminal has a desk only with the Terminals section on.
      (p.kind.kind === "agent" ||
        (p.kind.kind === "terminal" &&
          projects.find((x) => x.id === p.projectId)?.sections.terminals)) &&
      pillState(p.status, p.kind.kind, details[p.id] ?? UNTRACKED_ACTIVITY) ===
        "needs",
  );
  if (!next) return null;

  return (
    <button
      type="button"
      className={styles.next}
      title={`Next that needs you: ${next.name}`}
      onClick={() => openProcess(next.id)}
    >
      <NextIcon />
      <span className={styles.nextLabel}>Next: {next.name}</span>
    </button>
  );
}
