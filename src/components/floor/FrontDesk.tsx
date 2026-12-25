/**
 * The front desk: pinned to the bottom-right corner of the map (it does not pan
 * or zoom). Its line starts a job, the queue holds every job that needs the
 * user, the tray the finished jobs. The tray and the queue's +N open popovers
 * above the desk (`FrontDeskPopovers`, anchored on `data-desk`).
 */

import { useEffect, useRef, type FocusEvent } from "react";

import type { JobSummary } from "../../ipc/jobs";
import type { ProcessId } from "../../ipc/types";
import { formatRelativeTime } from "../../lib/dateFormat";
import { roomOf, useRooms } from "../../lib/floor/rooms";
import { personSheet } from "../../lib/floor/sprites";
import {
  askerOf,
  asksYou,
  groupJobs,
  SEND_MARK,
  toSend,
  unsent,
} from "../../lib/jobs";
import { useKeepFocus } from "../../lib/useKeepFocus";
import { useAssistantStore } from "../../state/assistantStore";
import { useFloorStore } from "../../state/floorStore";
import { useJobStore } from "../../state/jobStore";
import { AssistantDesk, deskLine, useAssistantDesk } from "../AssistantDesk";
import { PowerIcon } from "../icons";
import { JobComposer } from "../jobs/JobComposer";
import { JobQuestion, QuestionAnnouncer } from "../jobs/JobQuestion";
import { RoutinesButton } from "../routines/RoutinesButton";
import { Bot } from "./Bot";
import { TrayButton } from "./FrontDeskTray";
import { PaperFlight } from "./PaperFlight";
import styles from "./FrontDesk.module.css";

const MAX_QUEUE = 6;

export function FrontDesk({ onOpenList }: { onOpenList?: () => void }) {
  const jobs = useJobStore((s) => s.jobs);
  const order = useJobStore((s) => s.order);
  const state = useAssistantDesk();
  const desk = useFloorStore((s) => s.deskPopover);
  const enabled = useAssistantStore((s) => s.enabled);
  const deskRef = useRef<HTMLDivElement>(null);
  // An answered figure leaves the queue: the keyboard stays at the desk.
  const [surfaceRef] = useKeepFocus();
  const { forYou } = groupJobs(jobs, order);
  const n = forYou.length;
  const line =
    n === 0
      ? deskLine(state)
      : `${n} ${n === 1 ? "job needs" : "jobs need"} you`;

  return (
    <>
      <div ref={deskRef} className={styles.fd} data-pop={desk ?? undefined}>
        <div className={styles.plate}>Front desk</div>
        <div ref={surfaceRef} className={styles.top} tabIndex={-1}>
          <div className={styles.botRow}>
            <AssistantDesk state={state} hideLine />
            <RoutinesButton />
            <TrayButton />
          </div>
          <ul className={styles.queue} role="list" aria-label="Needs you">
            {forYou.slice(0, MAX_QUEUE).map((job) => (
              <JobFigure key={job.id} job={job} />
            ))}
            {n > MAX_QUEUE && (
              <li className={styles.moreItem}>
                <button
                  type="button"
                  className={styles.more}
                  aria-label={`Show all ${n}`}
                  title={`Show all ${n}`}
                  data-desk="list"
                  aria-expanded={desk === "list"}
                  onClick={onOpenList}
                >
                  +{n - MAX_QUEUE}
                </button>
              </li>
            )}
          </ul>
        </div>
        <div className={styles.line}>
          <span
            className={styles.state}
            data-need={n > 0 || undefined}
            title={line}
          >
            {line}
          </span>
          <button
            type="button"
            className={styles.power}
            aria-label="Assistant power"
            title={enabled ? "Turn assistant off" : "Turn assistant on"}
            aria-pressed={enabled}
            onClick={() =>
              void useAssistantStore.getState().setEnabled(!enabled)
            }
          >
            <PowerIcon size={14} />
          </button>
        </div>
        <div className={styles.compose}>
          <JobComposer />
        </div>
        {/* Mounted before a question arrives, so it is said once, here. */}
        {order.map((id) =>
          jobs[id] ? <QuestionAnnouncer key={id} job={jobs[id]} /> : null,
        )}
      </div>
      <PaperFlight from={deskRef} />
    </>
  );
}

/** Rings the agent's desk on the map while its figure is hovered or focused. */
function useRing(pid: ProcessId | null | undefined) {
  // A figure that leaves while hovered (answered) drops its ring.
  useEffect(
    () => () => {
      const floor = useFloorStore.getState();
      if (pid && floor.hoverDesk === pid) floor.setHoverDesk(null);
    },
    [pid],
  );
  const ring = (on: boolean) => {
    const floor = useFloorStore.getState();
    if (!pid) return;
    if (on) floor.setHoverDesk(pid);
    else if (floor.hoverDesk === pid) floor.setHoverDesk(null);
  };
  return {
    onMouseEnter: () => ring(true),
    onMouseLeave: () => ring(false),
    onFocus: () => ring(true),
    onBlur: (e: FocusEvent) => {
      if (!e.currentTarget.contains(e.relatedTarget as Node | null))
        ring(false);
    },
  };
}

/** A job's question to the user, its message to send, or its result: the figure's card and the +N list. */
export function JobBrief({
  job,
  inList = false,
}: {
  job: JobSummary;
  /** The list has no figure to click, so a question needs Open too. */
  inList?: boolean;
}) {
  const openJob = useFloorStore((s) => s.openJob);
  const asks = !!asksYou(job);
  const message = toSend(job) && unsent(job);
  const text = message ? `Waits to be sent: ${message.text}` : job.statusLine;
  const asker = askerOf(job);
  const meta = [
    job.routine && `Routine ${job.routine.name}`,
    asker && `For ${asker}`,
    job.project?.name,
    job.agent?.name,
  ]
    .filter(Boolean)
    .join(" · ");
  return (
    <>
      <div className={styles.l1}>
        <span className={`${styles.who} ${styles.title}`} title={job.title}>
          {job.title}
        </span>
        <span className={styles.age} title={job.updatedAt}>
          {formatRelativeTime(job.updatedAt, new Date(), { compact: true })}
        </span>
      </div>
      {meta && <div className={styles.l2}>{meta}</div>}
      {asks ? (
        <div className={styles.ask}>
          <JobQuestion
            job={job}
            onOpenTerminal={() => openJob(job.id, "terminal")}
            onOpenThread={() => openJob(job.id)}
          />
        </div>
      ) : (
        text && <p className={styles.text}>{text}</p>
      )}
      {(!asks || (inList && !job.routineDraft)) && (
        <div className={styles.acts}>
          <button
            type="button"
            aria-label={`Open ${job.title}`}
            onClick={() => openJob(job.id)}
          >
            Open
          </button>
        </div>
      )}
    </>
  );
}

/** One job that needs the user; its card shows on hover or keyboard focus (CSS). */
function JobFigure({ job }: { job: JobSummary }) {
  const rooms = useRooms();
  const openJob = useFloorStore((s) => s.openJob);
  const pid = job.agent?.processId;
  const ring = useRing(pid);
  const asks = !!asksYou(job);
  const message = toSend(job);
  const sender = askerOf(job);
  const kind = asks ? "question" : message ? "message" : "result";
  return (
    <li className={styles.q} data-kind={kind} {...ring}>
      <button
        type="button"
        className={styles.fig}
        aria-label={`${job.title}: ${asks ? "asks you" : `has ${message ?? "a result"}`}${sender ? `, for ${sender}` : ""}`}
        onClick={() => openJob(job.id)}
      >
        <span className={styles.pad}>
          {sender ? (
            <span
              className={styles.person}
              style={{ backgroundImage: personSheet() }}
              aria-hidden="true"
            />
          ) : (
            <Bot
              color={job.agent?.color ?? null}
              state={kind === "result" ? "working" : "needs"}
              seed={pid ?? job.id}
              size={32}
              variant={pid ? (roomOf(pid, rooms)?.variants[pid] ?? 0) : 0}
            />
          )}
          <span className={styles.mark} aria-hidden="true">
            {asks ? "?" : message ? SEND_MARK : "✓"}
          </span>
        </span>
        {sender && <span className={styles.sender}>{sender}</span>}
      </button>
      <div className={styles.card}>
        <div className={styles.cardIn}>
          <JobBrief job={job} />
        </div>
      </div>
    </li>
  );
}
