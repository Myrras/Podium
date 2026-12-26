/**
 * One job opened: who asked, the shared thread with its open question and an
 * input, and the agent's terminal one tab away. Fills its host.
 */

import {
  Fragment,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent,
} from "react";

import type { JobSummary, Outgoing, ThreadEntry } from "../../ipc/jobs";
import { askerOf, unsent, withoutQuote } from "../../lib/jobs";
import { subagentProcess } from "../../lib/subagents";
import { watchInThread } from "../../state/agentActivityStore";
import { useAssistantStore } from "../../state/assistantStore";
import { useDraft, useDraftStore } from "../../state/draftStore";
import { useJobStore, watchJob } from "../../state/jobStore";
import { useProcessStore } from "../../state/processStore";
import { CloseIcon, SendIcon } from "../icons";
import { Markdown } from "../Markdown";
import { MadeRoutine, RoutineLink } from "../routines/RoutineLink";
import { RuleOffer } from "../RulesSection";
import { TerminalPane } from "../TerminalPane";
import { JobOutgoing } from "./JobOutgoing";
import { JobQuestion, QuestionAnnouncer } from "./JobQuestion";
import { JobStatePill } from "./JobStatePill";
import { useAutoGrow } from "./useAutoGrow";
import styles from "./JobThread.module.css";

export type JobTab = "thread" | "terminal";

const TABS: [JobTab, string][] = [
  ["thread", "Thread"],
  ["terminal", "Terminal"],
];

/** How far from the bottom still counts as "at the bottom". */
const AT_BOTTOM_PX = 40;

/** The name above each sender's messages. */
function senderNames(job: JobSummary): Record<ThreadEntry["from"], string> {
  return {
    you: "You",
    agent: job.agent?.name ?? "Agent",
    dispatcher: "Dispatcher",
    podium: "Podium",
    colleague: askerOf(job) ?? "Colleague",
  };
}

interface Props {
  id: string;
  onClose?: () => void;
  defaultTab?: JobTab;
  /** The host shows this agent's terminal elsewhere; this moves it here. */
  onShowHere?: () => void;
  /** Open another job in this place. */
  onOpenJob?: (id: string) => void;
}

export function JobThread(props: Props) {
  // Keyed: tab, scroll and draft belong to one job.
  return <Thread key={props.id} {...props} />;
}

function Thread({
  id,
  onClose,
  defaultTab = "thread",
  onShowHere,
  onOpenJob,
}: Props) {
  const job = useJobStore((s) => s.jobs[id]);
  const jobs = useJobStore((s) => s.jobs);
  const thread = useJobStore((s) => s.threads[id]);
  const loadThread = useJobStore((s) => s.loadThread);
  const resyncs = useJobStore((s) => s.resyncs);
  const seen = useJobStore((s) => s.seen);
  const reopen = useJobStore((s) => s.reopen);
  const allowChanges = useJobStore((s) => s.allowChanges);
  const [tab, setTab] = useState(defaultTab);

  const exists = !!job;
  const unseen = !!job && !job.seen;

  useEffect(() => watchJob(id), [id]);

  useEffect(() => {
    if (exists) void loadThread(id);
  }, [id, exists, loadThread, resyncs]);

  // Seen on opening, and again for what arrives while the user can see it:
  // `visible` alone is also a window behind the one they work in.
  const opened = useRef(false);
  useEffect(() => {
    if (!exists || tab !== "thread") return;
    const mark = () => {
      if (document.visibilityState !== "visible" || !document.hasFocus())
        return;
      if (opened.current && !unseen) return;
      opened.current = true;
      void seen(id);
    };
    mark();
    window.addEventListener("focus", mark);
    document.addEventListener("visibilitychange", mark);
    return () => {
      window.removeEventListener("focus", mark);
      document.removeEventListener("visibilitychange", mark);
    };
  }, [id, exists, tab, unseen, seen]);

  const waits = job && unsent(job)?.id;
  const logRef = useRef<HTMLDivElement>(null);
  const atBottom = useRef(true);
  const draft = job?.routineDraft?.id;
  useLayoutEffect(() => {
    const log = logRef.current;
    if (!log) return;
    // A proposal is read from its top; the buttons are under all of it.
    const card = draft && log.querySelector("[data-draft]");
    if (card)
      log.scrollTop +=
        card.getBoundingClientRect().top - log.getBoundingClientRect().top;
    else if (atBottom.current) log.scrollTop = log.scrollHeight;
  }, [thread, job?.question?.id, draft, waits, tab]);

  if (!job) {
    return (
      <div className={styles.thread}>
        <header className={styles.header}>
          <p className={styles.gone}>This job is no longer there.</p>
          {onClose && <Close onClose={onClose} />}
        </header>
      </div>
    );
  }

  // Manual activation: the terminal grabs the focus, so arrows only move it.
  function onTabKey(e: KeyboardEvent<HTMLDivElement>) {
    if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(e.key)) return;
    e.preventDefault();
    const tabs = [...e.currentTarget.querySelectorAll("button")];
    const at = tabs.indexOf(e.target as HTMLButtonElement);
    const next =
      e.key === "Home"
        ? 0
        : e.key === "End"
          ? tabs.length - 1
          : (at + (e.key === "ArrowRight" ? 1 : -1) + tabs.length) %
            tabs.length;
    tabs[next].focus();
  }

  const items = thread && inOrder(job, thread);
  const last = items?.[items.length - 1];
  const finished = job.state === "ready" || job.state === "done";
  const onlyReads =
    job.origin.type === "colleague" && !!job.agent && !job.changesAllowed;
  const panel = (name: JobTab) => ({
    role: "tabpanel",
    id: `job-${id}-${name}`,
    "aria-labelledby": `job-${id}-${name}-tab`,
    className: styles.panel,
  });

  return (
    <div className={styles.thread}>
      <header className={styles.header}>
        <div className={styles.head}>
          <h2 className={styles.title} title={job.title}>
            {job.title}
          </h2>
          <div className={styles.sub}>
            <JobStatePill job={job} />
            <span className={styles.asker}>
              {job.routine ? (
                <RoutineLink routine={job.routine} />
              ) : job.origin.type === "colleague" ? (
                `Asked by ${askerOf(job)} · ${job.origin.source}`
              ) : (
                "You asked"
              )}
            </span>
          </div>
          {job.linked.map(
            (other) =>
              jobs[other] && (
                <button
                  key={other}
                  type="button"
                  className={`${styles.linked} ghost`}
                  onClick={() => onOpenJob?.(other)}
                >
                  Works in the same files as {jobs[other].title}
                </button>
              ),
          )}
        </div>
        {onClose && <Close onClose={onClose} />}
      </header>
      <div className={styles.tabs} role="tablist" onKeyDown={onTabKey}>
        {TABS.map(([name, label]) => (
          <button
            key={name}
            type="button"
            role="tab"
            id={`job-${id}-${name}-tab`}
            aria-controls={`job-${id}-${name}`}
            aria-selected={tab === name}
            tabIndex={tab === name ? 0 : -1}
            className={styles.tab}
            onClick={() => setTab(name)}
          >
            {label}
          </button>
        ))}
      </div>
      {/* Stays mounted while hidden, to keep the reading position. */}
      <div {...panel("thread")} hidden={tab !== "thread"}>
        <div
          className={styles.log}
          ref={logRef}
          // Scrollable by keyboard.
          tabIndex={0}
          aria-label="Messages"
          role="region"
          onScroll={(e) => {
            const el = e.currentTarget;
            atBottom.current =
              el.scrollHeight - el.scrollTop - el.clientHeight < AT_BOTTOM_PX;
          }}
        >
          {items ? (
            <Entries job={job} items={items} />
          ) : (
            <p className={styles.note}>Loading…</p>
          )}
          <JobQuestion
            job={job}
            above={isEntry(last) ? last : undefined}
            onOpenTerminal={() => setTab("terminal")}
          />
          {job.question?.to === "colleague" && !asksIn(job) && (
            <p className={styles.note}>{job.question.text}</p>
          )}
        </div>
        {onlyReads && (
          <div className={styles.bar}>
            <p>
              This agent can only read. Once you allow changes, you are asked
              before it hears what a colleague writes.
            </p>
            <button type="button" onClick={() => void allowChanges(id)}>
              Allow changes
            </button>
          </div>
        )}
        {finished && (
          <div className={styles.bar}>
            <p>Send a message and the same agent comes back.</p>
            <button type="button" onClick={() => void reopen(id)}>
              Reopen
            </button>
          </div>
        )}
        <MessageInput id={id} />
      </div>
      <div {...panel("terminal")} hidden={tab !== "terminal"}>
        {tab === "terminal" && <Terminal job={job} onShowHere={onShowHere} />}
      </div>
      <QuestionAnnouncer job={job} />
    </div>
  );
}

function Close({ onClose }: { onClose: () => void }) {
  return (
    <button
      type="button"
      className={`${styles.close} ghost`}
      aria-label="Close thread"
      title="Close"
      onClick={onClose}
    >
      <CloseIcon />
    </button>
  );
}

/** The message that asks the colleague the open question. */
const asksIn = (job: JobSummary) =>
  job.outgoing?.find((o) => o.question === job.question?.id);

type Item = ThreadEntry | Outgoing;

const isEntry = (item?: Item): item is ThreadEntry =>
  !!item && !("kind" in item);

/** What went out has its place in time; the rest waits at the end. */
function inOrder(job: JobSummary, thread: ThreadEntry[]) {
  // Asking also records the question in the thread; it is shown once, with its
  // buttons, at the end.
  const asked =
    job.question &&
    [...thread]
      .reverse()
      .find((e) => e.from !== "you" && e.text === job.question?.text);
  // A question to the colleague is shown as the message it is.
  const said = new Set(job.outgoing?.map((out) => out.entry));
  const items: Item[] = thread.filter((e) => e !== asked && !said.has(e.id));
  for (const out of job.outgoing ?? []) {
    const at = Date.parse(out.at);
    const next =
      out.state === "sent"
        ? items.findIndex((item) => Date.parse(item.at) > at)
        : -1;
    items.splice(next < 0 ? items.length : next, 0, out);
  }
  return items;
}

function Entries({ job, items }: { job: JobSummary; items: Item[] }) {
  const names = senderNames(job);
  return items.map((e, i) => {
    if (!isEntry(e)) {
      // By kind, so the field stays when the agent replaces its draft.
      const first = items.find(
        (o) => !isEntry(o) && o.kind === e.kind && o.state === "draft",
      );
      return (
        <JobOutgoing key={e === first ? e.kind : e.id} job={job} out={e} />
      );
    }
    const above = items[i - 1];
    return (
      <Fragment key={e.id}>
        <div className={styles.entry} data-from={e.from}>
          <span className={styles.from}>{names[e.from]}</span>
          {/* Markdown would hide where a link goes, or a comment. */}
          {e.from === "colleague" || e.quotes ? (
            <p className={styles.plain}>
              {e.quotes && isEntry(above)
                ? withoutQuote(job, e.text, above)
                : e.text}
            </p>
          ) : (
            <Markdown>{e.text}</Markdown>
          )}
          {e.routine && <MadeRoutine routine={e.routine} />}
        </div>
        <RuleOffer entry={e} project={job.project} />
      </Fragment>
    );
  });
}

function MessageInput({ id }: { id: string }) {
  const send = useJobStore((s) => s.send);
  const key = `message:${id}`;
  const [draft, setDraft] = useDraft(key, "");
  const sending = useRef(false);
  const ref = useRef<HTMLTextAreaElement>(null);
  useAutoGrow(ref, draft);

  async function submit() {
    const text = draft.trim();
    if (!text || sending.current) return;
    sending.current = true;
    const ok = await send(id, text);
    sending.current = false;
    // Kept when refused, or when more was typed meanwhile.
    if (ok && useDraftStore.getState()[key] === draft) setDraft(undefined);
  }

  return (
    <form
      className={styles.composer}
      onSubmit={(e) => {
        e.preventDefault();
        void submit();
      }}
    >
      <textarea
        ref={ref}
        rows={1}
        value={draft}
        aria-label="Message in this thread"
        placeholder="Say something to this agent"
        onChange={(e) => setDraft(e.target.value)}
        onKeyDown={(e) => {
          if (e.key !== "Enter" || e.shiftKey || e.nativeEvent.isComposing)
            return;
          e.preventDefault();
          void submit();
        }}
      />
      <button
        type="submit"
        className="primary"
        aria-label="Send"
        title="Send"
        disabled={!draft.trim()}
      >
        <SendIcon />
      </button>
    </form>
  );
}

function Terminal({
  job,
  onShowHere,
}: {
  job: JobSummary;
  onShowHere?: () => void;
}) {
  const id = job.agent?.processId;
  const own = useProcessStore((s) => s.processes.find((p) => p.id === id));
  // A helper is never in the process store.
  const subagent = useAssistantStore((s) =>
    s.subagents.find((a) => a.id === id),
  );
  // A queued one has no terminal yet.
  const process =
    own ?? (subagent?.startedAt ? subagentProcess(subagent) : undefined);
  const shown = onShowHere ? undefined : process?.id;
  useEffect(() => (shown ? watchInThread(shown) : undefined), [shown]);
  if (!process) {
    return <p className={styles.note}>The agent is not running.</p>;
  }
  // One xterm per process: two hosts would pull it back and forth.
  if (onShowHere) {
    return (
      <div className={styles.note}>
        <p>This terminal is open in the work area.</p>
        <button type="button" onClick={onShowHere}>
          Show it here
        </button>
      </div>
    );
  }
  return <TerminalPane process={process} hideActions />;
}
