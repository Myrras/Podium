/** A job's state as a word plus colour. */

import type { JobSummary } from "../../ipc/jobs";
import { askerOf, unsent } from "../../lib/jobs";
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
  // Something for the colleague waits for the user, also once the job is done.
  const unsaid = (waiting || job.state === "done") && !!unsent(job);
  const name = askerOf(job) ?? "a colleague";
  return (
    <span
      className={styles.pill}
      data-state={unsaid ? "needsYou" : waiting ? "waiting" : job.state}
    >
      {unsaid
        ? WORDS.needsYou
        : waiting
          ? `Waiting for ${name}`
          : WORDS[job.state]}
    </span>
  );
}
