/**
 * The front desk: pinned to the bottom-right corner of the map (it does not pan
 * or zoom). Its line starts a job, the queue holds every job that needs the user
 * and then the open Responses items, the tray the finished jobs. The house bot
 * (the chat), the tray and the queue's +N open popovers above the desk
 * (`FrontDeskPopovers`, anchored on `data-desk`).
 */

import { useEffect, useRef, useState, type FocusEvent } from "react";

import type { JobSummary } from "../../ipc/jobs";
import type { ProcessId, ResponseItem } from "../../ipc/types";
import { formatRelativeTime } from "../../lib/dateFormat";
import { showAgent } from "../../lib/floor/camera";
import { roomOf, useRooms } from "../../lib/floor/rooms";
import { personSheet } from "../../lib/floor/sprites";
import { groupJobs, jobAgentKeys } from "../../lib/jobs";
import { useKeepFocus } from "../../lib/useKeepFocus";
import { useAssistantStore } from "../../state/assistantStore";
import { useFloorStore } from "../../state/floorStore";
import { useJobStore } from "../../state/jobStore";
import { AssistantDesk, deskLine, useAssistantDesk } from "../AssistantDesk";
import { LOOK, OverviewAvatar, itemName, itemPlace } from "../OverviewRow";
import { CheckIcon, ParkIcon, PowerIcon, ReplyIcon, SendIcon } from "../icons";
import { JobComposer } from "../jobs/JobComposer";
import { JobQuestion, QuestionAnnouncer } from "../jobs/JobQuestion";
import { Bot } from "./Bot";
import { TrayButton } from "./FrontDeskTray";
import { PaperFlight } from "./PaperFlight";
import styles from "./FrontDesk.module.css";

const MAX_QUEUE = 6;

export function FrontDesk({
  onOpenChat,
  onOpenList,
}: {
  onOpenChat?: () => void;
  onOpenList?: () => void;
}) {
  const responses = useAssistantStore((s) => s.responses);
  const jobs = useJobStore((s) => s.jobs);
  const order = useJobStore((s) => s.order);
  const { state, helpers } = useAssistantDesk();
  const desk = useFloorStore((s) => s.deskPopover);
  const enabled = useAssistantStore((s) => s.enabled);
  const deskRef = useRef<HTMLDivElement>(null);
  // An answered figure leaves the queue: the keyboard stays at the desk.
  const [surfaceRef] = useKeepFocus();
  const { forYou } = groupJobs(jobs, order);
  // An agent with a job is queued as that job, not twice.
  const withJob = jobAgentKeys(jobs);
  const open = responses
    .filter((r) => r.state === "open" && !withJob.has(r.key))
    .sort((a, b) => Date.parse(b.createdAt) - Date.parse(a.createdAt));
  const queue = [
    ...forYou.map((job) => <JobFigure key={job.id} job={job} />),
    ...open.map((item) => <Figure key={item.key} item={item} />),
  ];
  const n = queue.length;
  const line =
    forYou.length === 0
      ? deskLine(state, helpers)
      : `${forYou.length} ${forYou.length === 1 ? "job needs" : "jobs need"} you`;

  return (
    <>
      <div ref={deskRef} className={styles.fd} data-pop={desk ?? undefined}>
        <div className={styles.plate}>Front desk</div>
        <div ref={surfaceRef} className={styles.top} tabIndex={-1}>
          <div className={styles.botRow}>
            <button
              type="button"
              className={styles.bot}
              aria-label="Open chat"
              title="Open chat"
              data-desk="chat"
              aria-expanded={desk === "chat"}
              onClick={onOpenChat}
            >
              <AssistantDesk
                state={state}
                helpers={helpers}
                size={48}
                hideLine
              />
            </button>
            <TrayButton />
          </div>
          <ul className={styles.queue} role="list" aria-label="Needs you">
            {queue.slice(0, MAX_QUEUE)}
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
            data-need={forYou.length > 0 || undefined}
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
  // A figure that leaves while hovered (parked, answered) drops its ring.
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

/** A job's question to the user, or its result: the figure's card and the +N list. */
export function JobBrief({
  job,
  inList = false,
}: {
  job: JobSummary;
  /** The list has no figure to click, so a question needs Open too. */
  inList?: boolean;
}) {
  const openJob = useFloorStore((s) => s.openJob);
  const asks = job.question?.to === "you";
  const meta = [
    job.origin.type === "colleague" && `For ${job.origin.name}`,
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
          />
        </div>
      ) : (
        job.statusLine && <p className={styles.text}>{job.statusLine}</p>
      )}
      {(!asks || inList) && (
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
  const asks = job.question?.to === "you";
  const sender = job.origin.type === "colleague" ? job.origin.name : null;
  return (
    <li className={styles.q} data-kind={asks ? "question" : "result"} {...ring}>
      <button
        type="button"
        className={styles.fig}
        aria-label={`${job.title}: ${asks ? "asks you" : "has a result"}${sender ? `, for ${sender}` : ""}`}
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
              state={asks ? "needs" : "working"}
              seed={pid ?? job.id}
              size={32}
              variant={pid ? (roomOf(pid, rooms)?.variants[pid] ?? 0) : 0}
            />
          )}
          <span className={styles.mark} aria-hidden="true">
            {asks ? "?" : "✓"}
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

/** One queued item; its card shows on hover or keyboard focus (CSS). */
function Figure({ item }: { item: ResponseItem }) {
  const parkResponse = useAssistantStore((s) => s.parkResponse);
  const dismissResponse = useAssistantStore((s) => s.dismissResponse);
  const replyResponse = useAssistantStore((s) => s.replyResponse);
  const [draft, setDraft] = useState<string | null>(null);
  const [sending, setSending] = useState(false);
  const pid = item.processId;
  const name = itemName(item);
  const place = itemPlace(item);
  const word = LOOK[item.reason].word;

  const ring = useRing(pid);

  async function send() {
    if (!draft?.trim() || sending) return;
    setSending(true);
    const sent = await replyResponse(item.id, draft);
    setSending(false);
    if (sent) setDraft(null);
  }

  return (
    <li className={styles.q} data-reason={item.reason} {...ring}>
      <button
        type="button"
        className={styles.fig}
        aria-label={name}
        onClick={() => {
          if (!pid) return;
          showAgent(pid);
          // Opening the agent handles Podium's item about it (see OverviewRow).
          if (item.key.startsWith("agent:")) void dismissResponse(item.key);
        }}
      >
        <OverviewAvatar item={item} size={32} />
      </button>
      <div className={styles.card}>
        <div className={styles.cardIn}>
          <div className={styles.l1}>
            <span className={styles.who}>{name}</span>
            <span className={styles.age} title={item.createdAt}>
              {formatRelativeTime(item.createdAt, new Date(), {
                compact: true,
              })}
            </span>
          </div>
          {(word || (place && place !== name)) && (
            <div className={styles.l2}>
              {word ? (
                <>
                  <b>{word}</b>
                  {place && ` in ${place}`}
                </>
              ) : (
                place
              )}
            </div>
          )}
          <p className={styles.text}>{item.text}</p>
          {draft !== null && (
            <div className={styles.replyRow}>
              <textarea
                className={styles.replyInput}
                rows={2}
                autoFocus
                value={draft}
                aria-label="Reply text"
                placeholder={`Reply to ${name}`}
                onChange={(e) => setDraft(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && !e.shiftKey) {
                    e.preventDefault();
                    void send();
                  } else if (e.key === "Escape") {
                    e.preventDefault(); // keep the enclosing popover open
                    setDraft(null);
                  }
                }}
              />
              <button
                type="button"
                className={styles.iconBtn}
                aria-label="Send reply"
                title="Send reply"
                disabled={!draft.trim() || sending}
                onClick={() => void send()}
              >
                <SendIcon />
              </button>
            </div>
          )}
          <div className={styles.acts}>
            <button
              type="button"
              className={styles.iconBtn}
              aria-label="Reply"
              title="Reply"
              aria-pressed={draft !== null}
              onClick={() => setDraft(draft === null ? "" : null)}
            >
              <ReplyIcon />
            </button>
            {item.reason !== "message" && (
              <button
                type="button"
                className={styles.iconBtn}
                aria-label="Park until it changes"
                title="Park until it changes"
                onClick={() => void parkResponse(item.key)}
              >
                <ParkIcon />
              </button>
            )}
            <button
              type="button"
              className={styles.iconBtn}
              aria-label={
                item.reason === "message" ? "Done: mark as read" : "Dismiss"
              }
              title={
                item.reason === "message" ? "Done: mark as read" : "Dismiss"
              }
              onClick={() => void dismissResponse(item.key)}
            >
              <CheckIcon />
            </button>
          </div>
        </div>
      </div>
    </li>
  );
}
