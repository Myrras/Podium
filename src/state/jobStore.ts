/**
 * Every job, with threads loaded on demand.
 *
 * The backend owns the list: commands change nothing here themselves, their
 * result arrives as a `jobs:changed` snapshot and `jobs:entry` events.
 */

import { create } from "zustand";

import { toIpcError } from "../ipc/commands";
import {
  jobAllowChanges,
  jobAnswer,
  jobCreate,
  jobGet,
  jobOutgoingSend,
  jobOutgoingSettle,
  jobReopen,
  jobSeen,
  jobSend,
  jobsList,
  type JobId,
  type JobSummary,
  type ThreadEntry,
} from "../ipc/jobs";
import type { Attachment, ProjectId } from "../ipc/types";
import { asksYou, unsent } from "../lib/jobs";
import { draftAsks } from "../lib/routines";
import { notifyAssistant } from "../lib/notify";
import { viewedAgentId } from "./agentActivityStore";
import { useAssistantStore } from "./assistantStore";
import { keepDraft, useDraftStore } from "./draftStore";
import { toastError } from "./toastStore";

/**
 * Bumped on every `jobs:changed` snapshot, so a `load` that started before
 * one can tell its answer is stale.
 */
let snapshotGen = 0;

/** Same guard for `loadThread` against `jobs:entry`. */
let entryGen = 0;

/** The latest `load`, and `loadThread` per job: only its answer counts. */
let lastLoad = 0;
const lastThreadLoad = new Map<JobId, number>();

/** The job whose thread is open. Nothing renders from it. */
let openThread: JobId | null = null;

/** A job's thread is on screen; call the result when it no longer is. */
export function watchJob(id: JobId): () => void {
  openThread = id;
  return () => {
    if (openThread === id) openThread = null;
  };
}

interface JobStoreState {
  jobs: Record<JobId, JobSummary>;
  /** Newest update first. */
  order: JobId[];
  /** Only the threads loaded so far. */
  threads: Record<JobId, ThreadEntry[]>;
  /** Whether a whole list has come in yet, from a `load` or a snapshot. */
  loaded: boolean;
  /** Every question and proposal a job has had for the user, by id. */
  asked: Set<string>;
  /** A job to open in the assistant panel, asked for from elsewhere. */
  wanted: JobId | null;
  /** Load the list (on app start). */
  load: () => Promise<void>;
  /** Goes up with every `resync`; an open thread loads itself again then. */
  resyncs: number;
  /** Load the list and the open thread again: events may have been missed. */
  resync: () => void;
  /** Load one job's thread (when it is opened). */
  loadThread: (id: JobId) => Promise<void>;
  /** Create a job; returns its id, or `null` when that failed. */
  create: (
    text: string,
    projectId?: ProjectId,
    attachments?: Attachment[],
  ) => Promise<JobId | null>;
  /** Send a message; returns whether it was accepted (clear the input then). */
  send: (id: JobId, text: string) => Promise<boolean>;
  /** Answer the question on screen; returns whether it was accepted. */
  answer: (id: JobId, questionId: string, answer: string) => Promise<boolean>;
  seen: (id: JobId) => Promise<void>;
  reopen: (id: JobId) => Promise<void>;
  /** Let the agent on a colleague's job change things. */
  allowChanges: (id: JobId) => Promise<void>;
  /** Send a message to the colleague; returns whether it is on its way. */
  sendOutgoing: (
    id: JobId,
    outgoingId: string,
    text: string,
  ) => Promise<boolean>;
  /** The user is done with a message to the colleague. */
  settleOutgoing: (id: JobId, outgoingId: string) => Promise<boolean>;
  /** Event applier for `jobs:changed`. */
  applyJobs: (jobs: JobSummary[]) => void;
  /** Event applier for `jobs:entry`. */
  applyEntry: (id: JobId, entry: ThreadEntry) => void;
}

/** What the user made of a message to the colleague, and the text it was. */
export interface Edit {
  text: string;
  of: string;
}

export const editKey = (outgoingId: string) => `outgoing:${outgoingId}`;

/**
 * The agent replaces its draft by one with a new id: what the user made of the
 * old one goes along. One that is gone for good takes it with it.
 */
function carryEdits(before: Record<JobId, JobSummary>, jobs: JobSummary[]) {
  const drafts = useDraftStore.getState();
  for (const { id, outgoing: now = [] } of jobs) {
    const was = before[id]?.outgoing ?? [];
    for (const old of was) {
      const edit = drafts[editKey(old.id)];
      if (!edit || now.some((o) => o.id === old.id)) continue;
      const next = now.find(
        (o) =>
          o.kind === old.kind &&
          o.state === "draft" &&
          !was.some((w) => w.id === o.id),
      );
      if (next) keepDraft(editKey(next.id), edit);
      keepDraft(editKey(old.id), undefined);
    }
  }
}

/** The state with `list` as the jobs. */
function withJobs(s: JobStoreState, list: JobSummary[]) {
  const jobs = Object.fromEntries(list.map((j) => [j.id, j]));
  // A job dropped at the cap takes its thread with it.
  const threads = Object.entries(s.threads).filter(([id]) => jobs[id]);
  return {
    loaded: true,
    asked: new Set([...s.asked, ...list.flatMap((j) => asksYou(j) ?? [])]),
    jobs,
    order: list.map((j) => j.id),
    threads: Object.fromEntries(threads),
  };
}

/**
 * One ping per job that starts to need the user, and per new thing it asks:
 * on the desktop while they are elsewhere, else a toast unless the job is on
 * screen. The first list is no news: the window (re)loaded, and the user was
 * told before. A job that is new after that is, unless they have seen it.
 */
function notifyJobs(
  { loaded, jobs: before, asked }: JobStoreState,
  jobs: JobSummary[],
) {
  // The "Desktop notifications" setting.
  if (!loaded || !useAssistantStore.getState().desktopNotifications) return;
  const front = document.hasFocus();
  const viewed = viewedAgentId();
  for (const job of jobs) {
    const was = before[job.id];
    if (!was && job.seen) continue;
    if (front && job.id === openThread) continue;
    if (viewed !== null && job.agent?.processId === viewed) continue;
    // A message for a colleague that only goes out once the user sends it: with
    // a result it says more than that there is one.
    const out = unsent(job);
    if (out && (!was || unsent(was)?.id !== out.id)) {
      notifyAssistant("Needs you", `${job.title}: ${out.text}`, !front);
      continue;
    }
    // A job that waits already can ask something new. What it asked before
    // and comes back is no news: the user is at it.
    const asks = job.state === "needsYou" ? asksYou(job) : undefined;
    if (asks ? asked.has(asks) : was?.state === job.state) continue;
    if (job.state === "needsYou")
      notifyAssistant(
        "Needs you",
        [
          job.title,
          job.routineDraft ? draftAsks(job.routineDraft) : job.question?.text,
        ]
          .filter(Boolean)
          .join(": "),
        !front,
      );
    else if (job.state === "ready")
      notifyAssistant("Result ready", job.title, !front);
  }
}

/** Run a command; a refusal becomes a toast. Returns whether it went through. */
async function attempt(what: string, call: Promise<void>): Promise<boolean> {
  try {
    await call;
    return true;
  } catch (e) {
    toastError(what, toIpcError(e).message);
    return false;
  }
}

export const useJobStore = create<JobStoreState>((set, get) => ({
  jobs: {},
  order: [],
  threads: {},
  loaded: false,
  asked: new Set(),
  wanted: null,

  load: async () => {
    const gen = snapshotGen;
    const mine = ++lastLoad;
    try {
      const jobs = await jobsList();
      // A snapshot that landed while this was in flight is newer.
      if (gen !== snapshotGen || mine !== lastLoad) return;
      notifyJobs(get(), jobs);
      carryEdits(get().jobs, jobs);
      set((s) => withJobs(s, jobs));
    } catch (e) {
      toastError("Could not load jobs", toIpcError(e).message);
    }
  },

  resyncs: 0,
  resync: () => {
    set((s) => ({ resyncs: s.resyncs + 1 }));
    void get().load();
  },

  loadThread: async (id) => {
    const mine = (lastThreadLoad.get(id) ?? 0) + 1;
    lastThreadLoad.set(id, mine);
    try {
      let gen: number;
      let thread: ThreadEntry[];
      // An entry that landed in flight may be missing from the answer.
      do {
        gen = entryGen;
        thread = (await jobGet(id)).thread;
        if (mine !== lastThreadLoad.get(id)) return;
      } while (gen !== entryGen);
      set((s) => ({ threads: { ...s.threads, [id]: thread } }));
    } catch (e) {
      toastError("Could not load the job", toIpcError(e).message);
    }
  },

  create: async (text, projectId, attachments) => {
    try {
      const job = await jobCreate(text, projectId, attachments);
      // The snapshot with this job is usually here already, and newer.
      if (!get().jobs[job.id]) {
        // A list still on its way was made without this job.
        snapshotGen++;
        set((s) => ({
          jobs: { ...s.jobs, [job.id]: job },
          order: [job.id, ...s.order],
        }));
      }
      return job.id;
    } catch (e) {
      toastError("Could not start the job", toIpcError(e).message);
      return null;
    }
  },

  send: (id, text) => attempt("Could not send the message", jobSend(id, text)),
  answer: (id, questionId, answer) =>
    attempt("Could not send the answer", jobAnswer(id, questionId, answer)),
  seen: async (id) => {
    await attempt("Could not mark the job as seen", jobSeen(id));
  },
  reopen: async (id) => {
    await attempt("Could not reopen the job", jobReopen(id));
  },
  allowChanges: async (id) => {
    await attempt("Could not allow changes", jobAllowChanges(id));
  },

  sendOutgoing: (id, outgoingId, text) =>
    attempt("Could not send it", jobOutgoingSend(id, outgoingId, text)),
  settleOutgoing: (id, outgoingId) =>
    attempt("Could not change the message", jobOutgoingSettle(id, outgoingId)),

  applyJobs: (jobs) => {
    snapshotGen++;
    notifyJobs(get(), jobs);
    carryEdits(get().jobs, jobs);
    set((s) => withJobs(s, jobs));
  },

  applyEntry: (id, entry) => {
    entryGen++;
    set((s) => {
      const thread = s.threads[id];
      // Not loaded, or `loadThread` already brought this one.
      if (!thread || thread.some((e) => e.id === entry.id)) return s;
      return { threads: { ...s.threads, [id]: [...thread, entry] } };
    });
  },
}));
