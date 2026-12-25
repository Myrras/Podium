/** The last runs of a routine, the newest first. */

import { useState } from "react";

import type { RoutineRun } from "../../ipc/routines";
import { formatTime } from "../../lib/dateFormat";
import { OUTCOMES } from "../../lib/routines";
import { showJob } from "../../lib/showJob";
import { useJobStore } from "../../state/jobStore";
import { useRoutineStore } from "../../state/routineStore";
import styles from "./Routines.module.css";

const FIRST = 3;

export function OutcomePill({ outcome }: { outcome: RoutineRun["outcome"] }) {
  return (
    <span className={styles.pill} data-state={outcome}>
      {OUTCOMES[outcome]}
    </span>
  );
}

export function RoutineRuns({ runs }: { runs: RoutineRun[] }) {
  const jobs = useJobStore((s) => s.jobs);
  const [all, setAll] = useState(false);
  if (runs.length === 0)
    return <p className={styles.help}>It has not run yet.</p>;
  return (
    <section aria-label="Last runs">
      <h3 className={styles.label}>Last runs</h3>
      <ul className={styles.runs}>
        {(all ? runs : runs.slice(0, FIRST)).map((run) => (
          <li key={`${run.at} ${run.outcome}`}>
            <time dateTime={run.at}>{formatTime(run.at)}</time>
            <OutcomePill outcome={run.outcome} />
            <span className={styles.why}>{run.why}</span>
            {run.job && jobs[run.job] && (
              <button
                type="button"
                className={styles.link}
                aria-label={`Open the job of ${formatTime(run.at)}`}
                onClick={() => {
                  useRoutineStore.getState().close();
                  showJob(run.job!);
                }}
              >
                Open job
              </button>
            )}
          </li>
        ))}
      </ul>
      {runs.length > FIRST && !all && (
        <button type="button" onClick={() => setAll(true)}>
          Show all {runs.length}
        </button>
      )}
    </section>
  );
}
