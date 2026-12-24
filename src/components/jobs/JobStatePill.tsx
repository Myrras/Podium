/** A job's state as a word plus colour. */

import type { JobSummary } from "../../ipc/jobs";
import styles from "./JobStatePill.module.css";

const WORDS = {
  starting: "Starting",
  working: "Working",
  needsYou: "Needs you",
  ready: "Ready",
  done: "Done",
} as const;

export function JobStatePill({ job }: { job: JobSummary }) {
  // A question for a colleague leaves the job `working`; say what it waits on.
  const waiting = job.question?.to === "colleague";
  const name =
    job.origin.type === "colleague" ? job.origin.name : "a colleague";
  return (
    <span className={styles.pill} data-state={waiting ? "waiting" : job.state}>
      {waiting ? `Waiting for ${name}` : WORDS[job.state]}
    </span>
  );
}
