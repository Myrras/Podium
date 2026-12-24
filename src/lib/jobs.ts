import type { JobId, JobSummary, Outgoing } from "../ipc/jobs";
import type { ProcessId } from "../ipc/types";

type Jobs = Record<JobId, JobSummary>;

/** What the empty job list offers to try; a click fills the input. */
export const EXAMPLE_REQUESTS = [
  "Fix the failing test",
  "Explain how this project is put together",
  "Write release notes for the last changes",
];

/** As people read a name: "Y o\u200bu" and "ＹＯＵ" are "You" too. */
const looks = (name: string) =>
  name
    .normalize("NFKC")
    .replace(/[\p{C}\p{Z}]/gu, "")
    .toLowerCase();

/**
 * The colleague who asked for the job, `null` when the user did. Anyone can
 * call themselves "You" in Slack: then it says that this is a colleague.
 */
export function askerOf(job: JobSummary | null): string | null {
  if (job?.origin.type !== "colleague") return null;
  const { name } = job.origin;
  const taken = ["You", "Agent", "Dispatcher", "Podium", job.agent?.name ?? ""];
  return taken.map(looks).includes(looks(name)) ? `${name} (colleague)` : name;
}

/** The job the agent in this process works on; the latest one if it had several. */
export function jobOfProcess(
  jobs: Jobs,
  order: JobId[],
  processId: ProcessId,
): JobSummary | undefined {
  const id = order.find((j) => jobs[j]?.agent?.processId === processId);
  return id === undefined ? undefined : jobs[id];
}

/** The Responses keys about agents that have a job: the job stands for them. */
export function jobAgentKeys(jobs: Jobs): Set<string> {
  return new Set(
    Object.values(jobs).flatMap((j) =>
      j.agent?.processId ? [`agent:${j.agent.processId}`] : [],
    ),
  );
}

/** The question or answer for the colleague that waits for the user, if any. */
export function unsent(job: JobSummary): Outgoing | undefined {
  return job.outgoing?.find(
    (o) =>
      (o.kind === "question" || o.kind === "answer") &&
      (o.state === "draft" || o.state === "failed" || o.state === "unknown"),
  );
}

/** Jobs by what they ask of the user. `order` is newest update first. */
export function groupJobs(jobs: Jobs, order: JobId[]) {
  const all = order.flatMap((id) => jobs[id] ?? []);
  const needsUser = (j: JobSummary) =>
    j.state === "needsYou" || (j.state !== "ready" && !!unsent(j));
  return {
    /** Waits for the user: questions, then results; the longest waiting first. */
    forYou: [
      ...all.filter(needsUser).reverse(),
      ...all.filter((j) => j.state === "ready").reverse(),
    ],
    underway: all.filter(
      (j) => (j.state === "starting" || j.state === "working") && !needsUser(j),
    ),
    done: all.filter((j) => j.state === "done" && !needsUser(j)),
  };
}
