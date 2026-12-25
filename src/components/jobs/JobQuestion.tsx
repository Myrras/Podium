/**
 * A job's open question to the user: its options as buttons, the recommended
 * one first, and a field for an own answer. `compact` is the bubble above a
 * desk: two lines of text and the buttons. The box around it is the host's.
 * One that stands in the agent's terminal only leads there, and in a bubble one
 * about a colleague's words leads to the thread.
 */

import { useState } from "react";

import type {
  JobQuestion as Question,
  JobSummary,
  ThreadEntry,
} from "../../ipc/jobs";
import { askerOf, unsent, withoutQuote } from "../../lib/jobs";
import { useDraft } from "../../state/draftStore";
import { useJobStore } from "../../state/jobStore";
import styles from "./JobQuestion.module.css";
import { AskerWhereabouts } from "./Whereabouts";

export function JobQuestion({
  job,
  onOpenTerminal,
  onOpenThread,
  compact = false,
  above,
}: {
  job: JobSummary;
  onOpenTerminal: () => void;
  /** For `compact`, which has no room for all of a colleague's words. */
  onOpenThread?: () => void;
  compact?: boolean;
  /** The thread's last entry, right above this. */
  above?: ThreadEntry;
}) {
  const question = job.question;
  if (question?.to !== "you") return null;
  const unread = compact && question.quotes;
  if (question.terminal || unread)
    return (
      <div className={styles.question} data-compact={compact || undefined}>
        <p className={styles.text} title={compact ? question.text : undefined}>
          {question.text}
        </p>
        <div className={styles.options}>
          <button
            type="button"
            className={`${styles.option} primary`}
            onClick={unread ? onOpenThread : onOpenTerminal}
          >
            {unread ? "Read and answer" : "Open terminal"}
          </button>
        </div>
      </div>
    );
  // Keyed: a new question starts with live buttons.
  return (
    <Open
      key={question.id}
      job={job}
      question={question}
      text={withoutQuote(job, question.text, above)}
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
  job,
  question,
  text,
  compact,
}: {
  job: JobSummary;
  question: Question;
  text: string;
  compact: boolean;
}) {
  const answer = useJobStore((s) => s.answer);
  const [sent, setSent] = useState(false);
  const [own, setOwn] = useDraft(`answer:${question.id}`, "");

  async function reply(text: string) {
    if (sent) return;
    setSent(true);
    // Accepted: stays disabled until the question is gone.
    if (await answer(job.id, question.id, text)) setOwn(undefined);
    else setSent(false);
  }

  const { options, recommended } = question;
  const first = options[recommended ?? -1];
  const ordered =
    first === undefined
      ? options
      : [first, ...options.filter((_, i) => i !== recommended)];

  return (
    <div className={styles.question} data-compact={compact || undefined}>
      <p className={styles.text} title={compact ? text : undefined}>
        {text}
      </p>
      {question.quotes && <AskerWhereabouts job={job} />}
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
            onKeyDown={(e) => {
              if (e.key !== "Escape" || !own) return;
              // Leaves the field for what is around it, and keeps the thread.
              e.preventDefault();
              e.currentTarget
                .closest<HTMLElement>("[tabindex]")
                ?.focus({ preventScroll: true });
            }}
          />
          <button type="submit" disabled={sent || !own.trim()}>
            Answer
          </button>
        </form>
      )}
    </div>
  );
}
