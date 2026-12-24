/** Every job, grouped by what it asks of the user. */

import { useState } from "react";

import type { JobSummary } from "../../ipc/jobs";
import { EXAMPLE_REQUESTS, groupJobs, jobAgentKeys } from "../../lib/jobs";
import { useAssistantStore } from "../../state/assistantStore";
import { useJobStore } from "../../state/jobStore";
import { useProjectStore } from "../../state/projectStore";
import { CaretIcon } from "../icons";
import { ResponsesSection } from "../ResponsesSection";
import { JobCard } from "./JobCard";
import type { JobTab } from "./JobThread";
import styles from "./JobList.module.css";

const DONE_PAGE = 20;

export function JobList({
  onOpen,
}: {
  onOpen: (id: string, tab?: JobTab) => void;
}) {
  const jobs = useJobStore((s) => s.jobs);
  const order = useJobStore((s) => s.order);
  const responses = useAssistantStore((s) => s.responses);
  const hasProject = useProjectStore((s) => s.projects.length > 0);
  const [doneOpen, setDoneOpen] = useState<boolean>();
  const [limit, setLimit] = useState(DONE_PAGE);
  // Opening a result moves it to Done: it must still be there on the way back.
  const [last, setLast] = useState<string>();

  const { forYou, underway, done } = groupJobs(jobs, order);
  // An agent with a job is already a card here.
  const agentKeys = jobAgentKeys(jobs);
  const hasResponses = responses.some((r) => !agentKeys.has(r.key));

  const lastAt = done.findIndex((j) => j.id === last);
  const showDone = doneOpen ?? lastAt >= 0;
  const shown = Math.max(limit, lastAt + 1);

  function open(id: string, tab?: JobTab) {
    setLast(id);
    setDoneOpen(undefined);
    onOpen(id, tab);
  }

  const cards = (list: JobSummary[]) => (
    <ul className={styles.cards}>
      {list.map((job) => (
        <li key={job.id} data-job={job.id}>
          <JobCard job={job} onOpen={open} />
        </li>
      ))}
    </ul>
  );

  if (order.length === 0 && !hasResponses) {
    // Without a project the welcome screen says where to start.
    if (!hasProject) return <p className={styles.empty}>Nothing on the go.</p>;
    return (
      <div className={styles.empty}>
        <p>Say what needs doing and an agent picks it up. For example:</p>
        <ul className={styles.examples}>
          {EXAMPLE_REQUESTS.map((example) => (
            <li key={example}>
              <button
                type="button"
                onClick={() => useAssistantStore.getState().setDraft(example)}
              >
                {example}
              </button>
            </li>
          ))}
        </ul>
      </div>
    );
  }

  return (
    <div className={styles.list}>
      {(forYou.length > 0 || hasResponses) && (
        <section aria-label="For you">
          <h2 className={styles.heading}>For you</h2>
          {cards(forYou)}
          {hasResponses && <ResponsesSection hideKeys={agentKeys} />}
        </section>
      )}
      {underway.length > 0 && (
        <section aria-label="Underway">
          <h2 className={styles.heading}>Underway</h2>
          {cards(underway)}
        </section>
      )}
      {done.length > 0 && (
        <section aria-label="Done">
          <h2 className={styles.heading}>
            <button
              type="button"
              className={`${styles.toggle} ghost`}
              aria-expanded={showDone}
              onClick={() => setDoneOpen(!showDone)}
            >
              <span className={styles.caret} data-open={showDone}>
                <CaretIcon />
              </span>
              Done ({done.length})
            </button>
          </h2>
          {showDone && (
            <>
              {cards(done.slice(0, shown))}
              {done.length > shown && (
                <button
                  type="button"
                  className={styles.more}
                  onClick={() => setLimit(shown + DONE_PAGE)}
                >
                  Show more
                </button>
              )}
            </>
          )}
        </section>
      )}
    </div>
  );
}
