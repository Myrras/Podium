/**
 * Jobs over IPC: hand-written types matching `podium_core::jobs`, the command
 * wrappers and the two events. Rejections are `IpcError`s, as in
 * `commands.ts`.
 */

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

import type { RoutineDraft } from "./routines";
import type { Attachment, ProcessId, ProjectId } from "./types";

export type JobId = string;

/** `ready` = a result waits for the user; `done` = finished and seen. */
export type JobState = "starting" | "working" | "needsYou" | "ready" | "done";

export type JobOrigin =
  | { type: "you" }
  | {
      type: "colleague";
      name: string;
      /** The app it came through, e.g. `Slack`. */
      source: string;
      conversation: string;
      thread: string;
      /** Trusted when the job was made, so it started without the user. */
      trusted: boolean;
    };

export interface JobQuestion {
  id: string;
  text: string;
  options: string[];
  /** Index into `options`. */
  recommended?: number;
  to: "you" | "colleague";
  /** It stands in the agent's terminal and is answered there. */
  terminal?: boolean;
  /** It has a colleague's words in it, all of which the user has to read. */
  quotes?: boolean;
}

/** The project a job is about; still readable once that is closed. */
export interface JobProject {
  /** Only while the project is open. */
  id?: ProjectId;
  root: string;
  /** Its name when the job was made. */
  name: string;
}

/** The agent on a job; without a `processId` it is not running. */
export interface JobAgent {
  processId?: ProcessId;
  sessionId?: string;
  name: string;
  color?: string;
}

export interface ThreadEntry {
  id: string;
  at: string;
  from: "you" | "agent" | "dispatcher" | "colleague" | "podium";
  text: string;
  /** A clicked answer: the words are not the user's own. */
  picked?: boolean;
  /** Podium's, with a colleague's words in it: plain text. */
  quotes?: boolean;
  /** Podium's, about this routine. */
  routine?: { id: string; name: string };
}

/** A message to the colleague who asked for the job. */
export interface Outgoing {
  id: string;
  kind: "onIt" | "question" | "answer" | "waits";
  text: string;
  /** `unknown` = it may have gone out; only the user sends it again. */
  state: "draft" | "sending" | "posting" | "sent" | "failed" | "unknown";
  /** Why it did not go out. */
  why?: string;
  /** It went without the user. */
  auto?: boolean;
  /** When its state last changed. */
  at: string;
  /** The question it asks, and the thread entry of that. */
  question?: string;
  entry?: string;
}

/** A job without its thread: what the list and `jobs:changed` carry. */
export interface JobSummary {
  id: JobId;
  title: string;
  state: JobState;
  origin: JobOrigin;
  project?: JobProject;
  agent?: JobAgent;
  question?: JobQuestion;
  statusLine: string;
  /** File names only. */
  attachments: string[];
  linked: JobId[];
  /** Whether the user has seen the latest question or result. */
  seen: boolean;
  /** The user lets the agent on a colleague's job change things. */
  changesAllowed?: boolean;
  /** The id of the colleague who asked, where they asked. */
  askerId?: string;
  /** The routine it is a run of; its origin stays the user. */
  routine?: { id: string; name: string };
  /** What its agent proposes to do with a routine; the user decides. */
  routineDraft?: RoutineDraft;
  /** What goes out to the colleague, or went, oldest first. */
  outgoing?: Outgoing[];
  createdAt: string;
  updatedAt: string;
}

export interface Job extends JobSummary {
  thread: ThreadEntry[];
}

/** Every job, newest update first. */
export function jobsList(): Promise<JobSummary[]> {
  return invoke("jobs_list");
}

/** One job with its thread. */
export function jobGet(id: JobId): Promise<Job> {
  return invoke("job_get", { id });
}

/** Create a job; the origin is always the user. */
export function jobCreate(
  text: string,
  projectId?: ProjectId,
  attachments: Attachment[] = [],
): Promise<JobSummary> {
  return invoke("job_create", { text, projectId, attachments });
}

/** Send a message on a job; reopens a finished one. */
export function jobSend(id: JobId, text: string): Promise<void> {
  return invoke("job_send", { id, text });
}

/** Answer a question; refused unless it is the job's open one. */
export function jobAnswer(
  id: JobId,
  questionId: string,
  answer: string,
): Promise<void> {
  return invoke("job_answer", { id, questionId, answer });
}

/** Let the agent on a colleague's job change things from now on. */
export function jobAllowChanges(id: JobId): Promise<void> {
  return invoke("job_allow_changes", { id });
}

/**
 * Send a message to the colleague as it reads now, changed or not; also to try
 * one again. How it goes arrives in `jobs:changed`.
 */
export function jobOutgoingSend(
  id: JobId,
  outgoingId: string,
  text: string,
): Promise<void> {
  return invoke("job_outgoing_send", { id, outgoingId, text });
}

/** Leave a message unsent; one that may have gone out did. */
export function jobOutgoingSettle(
  id: JobId,
  outgoingId: string,
): Promise<void> {
  return invoke("job_outgoing_settle", { id, outgoingId });
}

/** The user looked at the job: a `ready` one becomes `done`. */
export function jobSeen(id: JobId): Promise<void> {
  return invoke("job_seen", { id });
}

/** Put a `ready` or `done` job back to work. */
export function jobReopen(id: JobId): Promise<void> {
  return invoke("job_reopen", { id });
}

/** The job list changed: every job, newest update first. */
export function onJobsChanged(
  handler: (event: { jobs: JobSummary[] }) => void,
): Promise<UnlistenFn> {
  return listen<{ jobs: JobSummary[] }>("jobs:changed", (e) =>
    handler(e.payload),
  );
}

/** An entry was added to a job's thread; follows its `jobs:changed`. */
export function onJobEntry(
  handler: (event: { jobId: JobId; entry: ThreadEntry }) => void,
): Promise<UnlistenFn> {
  return listen<{ jobId: JobId; entry: ThreadEntry }>("jobs:entry", (e) =>
    handler(e.payload),
  );
}
