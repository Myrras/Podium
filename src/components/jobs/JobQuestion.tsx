/**
 * A job's open question to the user: its options as buttons, the recommended
 * one first, and a field for an own answer. `compact` is the bubble above a
 * desk: two lines of text and the buttons. The box around it is the host's.
 * One that stands in the agent's terminal only leads there.
 */

import { useState } from "react";

import type { JobQuestion as Question, JobSummary } from "../../ipc/jobs";
import { askerOf, unsent } from "../../lib/jobs";
import { useJobStore } from "../../state/jobStore";
import styles from "./JobQuestion.module.css";

export function JobQuestion({
  job,
  onOpenTerminal,
  compact = false,
}: {
  job: JobSummary;
  onOpenTerminal: () => void;
  compact?: boolean;
}) {
  const question = job.question;
  if (question?.to !== "you") return null;
  if (question.terminal)
    return (
      <div className={styles.question} data-compact={compact || undefined}>
        <p className={styles.text} title={compact ? question.text : undefined}>
          {question.text}
        </p>
        <div className={styles.options}>
          <button
            type="button"
            className={`${styles.option} primary`}
            onClick={onOpenTerminal}
          >
            Open terminal
          </button>
        </div>
      </div>
    );
  // Keyed: a new question starts with live buttons and an empty field.
  return (
    <Open
      key={question.id}
      jobId={job.id}
      question={question}
      compact={compact}
    />
  );
}

/** Says a new question politely; must be mounted before the question arrives. */
export function QuestionAnnouncer({ job }: { job: JobSummary }) {
  return (
    <span className="visually-hidden" role="status">
      {job.question?.to === "you"
        ? `${job.title} asks: ${job.question.text}`
        : unsent(job) &&
          `${job.title}: a message to ${askerOf(job)} waits for you`}
    </span>
  );
}

function Open({
  jobId,
  question,
  compact,
}: {
  jobId: string;
  question: Question;
  compact: boolean;
}) {
  const answer = useJobStore((s) => s.answer);
  const [sent, setSent] = useState(false);
  const [own, setOwn] = useState("");

  async function reply(text: string) {
    if (sent) return;
    setSent(true);
    // Accepted: stays disabled until the question is gone.
    if (!(await answer(jobId, question.id, text))) setSent(false);
  }

  const { options, recommended } = question;
  const first = options[recommended ?? -1];
  const ordered =
    first === undefined
      ? options
      : [first, ...options.filter((_, i) => i !== recommended)];

  return (
    <div className={styles.question} data-compact={compact || undefined}>
      <p className={styles.text} title={compact ? question.text : undefined}>
        {question.text}
      </p>
      {ordered.length > 0 && (
        <div className={styles.options}>
          {ordered.map((option, i) => {
            const best = i === 0 && first !== undefined;
            return (
              <button
                key={i}
                type="button"
                className={best ? `${styles.option} primary` : styles.option}
                disabled={sent}
                onClick={() => void reply(option)}
              >
                {option}
                {best && (
                  <span className="visually-hidden"> (recommended)</span>
                )}
              </button>
            );
          })}
        </div>
      )}
      {!compact && (
        <form
          className={styles.own}
          onSubmit={(e) => {
            e.preventDefault();
            if (own.trim()) void reply(own.trim());
          }}
        >
          <input
            value={own}
            readOnly={sent}
            aria-label="Your own answer"
            placeholder="Your own answer"
            onChange={(e) => setOwn(e.target.value)}
          />
          <button type="submit" disabled={sent || !own.trim()}>
            Answer
          </button>
        </form>
      )}
    </div>
  );
}
