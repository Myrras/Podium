/**
 * The thread of a job in an overlay over the floor, in the terminal modal's
 * window: it holds the same terminal, one tab away.
 */

import { useEffect, useRef } from "react";
import { createPortal } from "react-dom";

import { useKeepFocus, useReturnFocus } from "../../lib/useKeepFocus";
import { useSavedSize } from "../../lib/useSavedSize";
import { useFloorStore } from "../../state/floorStore";
import { useJobStore } from "../../state/jobStore";
import { JobThread } from "../jobs/JobThread";
import { blurWithin } from "../Popover";
import shell from "./FloorTerminalModal.module.css";
import styles from "./JobModal.module.css";
import { trapTab } from "./trapTab";

export function JobModal() {
  const jobId = useFloorStore((s) => s.jobId);
  const tab = useFloorStore((s) => s.jobTab);
  const closeJob = useFloorStore((s) => s.closeJob);
  const title = useJobStore((s) => (jobId ? s.jobs[jobId]?.title : undefined));
  const overlay = useRef<HTMLDivElement>(null);
  const sized = useSavedSize("job");
  const [cardRef, release] = useKeepFocus(sized);
  useReturnFocus(jobId !== null, "[data-floor-map]");
  // Esc needs focus inside the card: take it when a thread opens.
  useEffect(() => {
    const card = overlay.current?.firstElementChild as HTMLElement | null;
    if (card && !card.contains(document.activeElement))
      card.focus({ preventScroll: true });
  }, [jobId]);
  if (jobId === null) return null;

  const close = () => {
    release();
    blurWithin(overlay.current);
    closeJob();
  };

  return createPortal(
    <div
      ref={overlay}
      className={shell.overlay}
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
        aria-label={title ?? "Job"}
        tabIndex={-1}
        onKeyDown={(e) => {
          // A menu portalled out of the card bubbles here: its keys are its own.
          if (!e.currentTarget.contains(e.target as Node)) return;
          trapTab(e);
          // Esc in the terminal is for the agent.
          if (
            e.key === "Escape" &&
            !e.defaultPrevented &&
            !(e.target as Element).closest(".xterm")
          )
            close();
        }}
      >
        <JobThread
          id={jobId}
          defaultTab={tab}
          onClose={close}
          onOpenJob={useFloorStore.getState().openJob}
        />
      </div>
    </div>,
    document.body,
  );
}
