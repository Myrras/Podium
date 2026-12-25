/** One job in a list. The whole card opens it; an open question is answered here. */

import type { JobSummary } from "../../ipc/jobs";
import { formatRelativeTime } from "../../lib/dateFormat";
import type { DeskState } from "../../lib/floor/types";
import { askerOf, asksYou, unsent } from "../../lib/jobs";
import { Bot } from "../floor/Bot";
import { RoutineLink } from "../routines/RoutineLink";
import { JobQuestion, QuestionAnnouncer } from "./JobQuestion";
import { JobStatePill } from "./JobStatePill";
import type { JobTab } from "./JobThread";
import styles from "./JobCard.module.css";

const POSE: Record<JobSummary["state"], DeskState> = {
  starting: "working",
  working: "working",
  needsYou: "needs",
  ready: "idle",
  done: "idle",
};

export function JobCard({
  job,
  onOpen,
}: {
  job: JobSummary;
  onOpen: (id: string, tab?: JobTab) => void;
}) {
  const asker = askerOf(job);
  const meta = [asker && `For ${asker}`, job.project?.name, job.agent?.name]
    .filter(Boolean)
    .join(" · ");
  return (
    <article className={styles.card} data-state={job.state}>
      <Bot
        color={job.agent?.color ?? null}
        state={unsent(job) ? "needs" : POSE[job.state]}
        seed={job.agent?.processId ?? job.id}
        size={32}
      />
      <div className={styles.body}>
        <h3 className={styles.heading}>
          <button
            type="button"
            className={styles.title}
            title={job.title}
            onClick={() => onOpen(job.id)}
          >
            {job.title}
          </button>
        </h3>
        <div className={styles.line}>
          <JobStatePill job={job} />
          <time className={styles.time} dateTime={job.updatedAt}>
            {formatRelativeTime(job.updatedAt, new Date(), { compact: true })}
          </time>
        </div>
        {meta && <div className={styles.meta}>{meta}</div>}
        {job.routine && (
          <div className={styles.meta}>
            <RoutineLink routine={job.routine} />
          </div>
        )}
        {job.statusLine && <p className={styles.status}>{job.statusLine}</p>}
      </div>
      {asksYou(job) && (
        <div className={styles.ask}>
          <JobQuestion
            job={job}
            onOpenTerminal={() => onOpen(job.id, "terminal")}
            onOpenThread={() => onOpen(job.id)}
          />
        </div>
      )}
      <QuestionAnnouncer job={job} />
    </article>
  );
}
