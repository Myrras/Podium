import type { JobId, JobSummary } from "../ipc/jobs";
import type { ProcessId } from "../ipc/types";

type Jobs = Record<JobId, JobSummary>;

/** What the empty job list offers to try; a click fills the input. */
export const EXAMPLE_REQUESTS = [
  "Fix the failing test",
  "Explain how this project is put together",
  "Write release notes for the last changes",
];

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

/** Jobs by what they ask of the user. `order` is newest update first. */
export function groupJobs(jobs: Jobs, order: JobId[]) {
  const all = order.flatMap((id) => jobs[id] ?? []);
  const oldestFirst = (state: JobSummary["state"]) =>
    all.filter((j) => j.state === state).reverse();
  return {
    /** Waits for the user: questions, then results; the longest waiting first. */
    forYou: [...oldestFirst("needsYou"), ...oldestFirst("ready")],
    underway: all.filter(
      (j) => j.state === "starting" || j.state === "working",
    ),
    done: all.filter((j) => j.state === "done"),
  };
}
