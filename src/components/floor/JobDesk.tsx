/**
 * The desk of a job whose agent is not there: still on its way, or stopped.
 * As large as an agent's desk, which takes its place once the agent is back.
 */

import type { CSSProperties, HTMLAttributes, ReactNode } from "react";

import type { JobSummary } from "../../ipc/jobs";
import { followCamera } from "../../lib/floor/follow";
import { DESK_H } from "../../lib/floor/geometry";
import { jobMenu } from "../../lib/floor/menus";
import { jobDeskState } from "../../lib/floor/rooms";
import { personSheet } from "../../lib/floor/sprites";
import { askerOf, SEND_MARK, toSend } from "../../lib/jobs";
import { useContextMenu } from "../../lib/useContextMenu";
import { UNTRACKED_ACTIVITY } from "../../state/agentActivityStore";
import { useFloorStore } from "../../state/floorStore";
import { Bot } from "./Bot";
import styles from "./Desk.module.css";

/** The colleague a job is for, standing beside the desk; the label names them. */
export function Asker({ right }: { right?: boolean }) {
  return (
    <span
      className={styles.asker}
      data-right={right || undefined}
      style={{ backgroundImage: personSheet() }}
      aria-hidden="true"
    />
  );
}

/** An agent that was never there yet, against one that is gone. */
const onItsWay = (job: JobSummary) =>
  !job.agent && (job.state === "starting" || job.state === "working");

function stateText(job: JobSummary): string {
  if (job.state === "needsYou") return "waiting for you";
  if (job.state === "ready") return "ready to review";
  if (job.state === "done") return "done";
  return onItsWay(job) ? "starting" : "not running";
}

/** `variant`: the look of its bot; `children`: its question. */
export function JobDesk({
  job,
  variant = 0,
  drag,
  children,
}: {
  job: JobSummary;
  variant?: number;
  drag?: HTMLAttributes<HTMLButtonElement>;
  children?: ReactNode;
}) {
  const menu = useContextMenu(followCamera);
  const asker = askerOf(job);
  const starting = onItsWay(job);
  const message = toSend(job);
  const state = message ?? stateText(job);
  const review = job.state === "ready" && !message;
  // What a gone agent said last is no longer so.
  const live = !message && (starting || review || job.state === "needsYou");
  const label = (live && job.statusLine) || state;
  const name = [job.title, state, asker && `for ${asker}`]
    .filter(Boolean)
    .join(", ");

  return (
    <div className={styles.wrap}>
      <button
        type="button"
        className={styles.desk}
        data-state={jobDeskState(job, "ended")}
        data-overlay={review ? "review" : undefined}
        data-empty={starting || undefined}
        style={{ height: DESK_H } as CSSProperties}
        aria-label={name}
        title={label === state ? name : `${name}\n${label}`}
        onClick={() => useFloorStore.getState().openJob(job.id)}
        onContextMenu={(e) =>
          menu.open(e, jobMenu(job, null, UNTRACKED_ACTIVITY))
        }
        {...drag}
      >
        <span className={styles.pad}>
          <Bot
            color={job.agent?.color ?? null}
            state={jobDeskState(job, "ended")}
            seed={job.id}
            variant={variant}
          />
          {asker && <Asker />}
          {message && (
            <span className={`${styles.mark} ${styles.ask}`} aria-hidden="true">
              {SEND_MARK}
            </span>
          )}
          {review && (
            <span
              className={`${styles.mark} ${styles.check}`}
              aria-hidden="true"
            >
              ✓
            </span>
          )}
        </span>
        <span className={styles.name} data-wrap>
          {job.title}
        </span>
        <span className={styles.label}>
          {asker && `for ${asker}, `}
          {label}
        </span>
      </button>
      {children}
      {menu.element}
    </div>
  );
}
