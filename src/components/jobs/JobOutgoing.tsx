/**
 * Something for the colleague who asked: a draft that waits for the user's
 * Send, or how far a message got. The text is shown as it goes out, not as
 * Markdown.
 */

import { useRef, useState } from "react";

import type { JobSummary, Outgoing } from "../../ipc/jobs";
import { askerOf, canReach } from "../../lib/jobs";
import { useJobStore } from "../../state/jobStore";
import { toastError } from "../../state/toastStore";
import question from "./JobQuestion.module.css";
import styles from "./JobThread.module.css";
import { useAutoGrow } from "./useAutoGrow";
import { AskerWhereabouts } from "./Whereabouts";

export function JobOutgoing({ job, out }: { job: JobSummary; out: Outgoing }) {
  const send = useJobStore((s) => s.sendOutgoing);
  const settle = useJobStore((s) => s.settleOutgoing);
  const [edited, setEdited] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const ref = useRef<HTMLTextAreaElement>(null);
  const text = edited ?? out.text;
  // Not `text`: that stays the same when the field appears.
  useAutoGrow(ref, edited ?? "");

  const name = askerOf(job);
  const source = job.origin.type === "colleague" ? job.origin.source : "";
  const editable = out.state === "draft" || out.state === "failed";
  const reach = canReach(job);
  const editing = editable && reach && edited !== null;

  async function run(call: Promise<boolean>) {
    setBusy(true);
    if (await call) setEdited(null);
    setBusy(false);
  }

  const heading = {
    draft: `Draft for ${name}`,
    sending: `Sending to ${name}…`,
    posting: `Sending to ${name}…`,
    sent: `Sent to ${name}`,
    failed: `Not sent to ${name}`,
    unknown: `Maybe sent to ${name}`,
  }[out.state];
  const sendLabel = {
    failed: "Try again",
    unknown: "Send again",
  }[out.state as string];

  return (
    <div
      className={styles.entry}
      data-from="outgoing"
      data-state={out.state}
      role="group"
      aria-label={heading}
    >
      <span className={styles.from}>{heading}</span>
      <div className={question.question}>
        {editing ? (
          <textarea
            ref={ref}
            className={styles.edit}
            value={text}
            readOnly={busy}
            autoFocus
            aria-label={`Message to ${name}`}
            onChange={(e) => setEdited(e.target.value)}
          />
        ) : (
          <p className={question.text}>{out.text}</p>
        )}
        {editable && (
          <>
            <p className={styles.small}>
              It ends with a line that your AI assistant wrote it.
            </p>
            <AskerWhereabouts job={job} />
          </>
        )}
        {out.why && <p className={styles.why}>{out.why}</p>}
        {editable && !reach && !out.why && (
          <p className={styles.why}>
            Podium can't reach this conversation. Copy the text and send it
            yourself.
          </p>
        )}
        {out.state === "unknown" && (
          <p className={styles.why}>
            It may have gone out. Check it in {source} before you send it again.
          </p>
        )}
        {(editable || out.state === "unknown") && (
          <div className={question.options}>
            {reach && (
              <button
                type="button"
                className={
                  editable ? `${question.option} primary` : question.option
                }
                disabled={busy || !text.trim()}
                onClick={() => void run(send(job.id, out.id, text))}
              >
                {sendLabel ?? `Send to ${name}`}
              </button>
            )}
            {editable && reach && (
              <button
                type="button"
                disabled={busy}
                onClick={() => setEdited(editing ? null : out.text)}
              >
                {editing ? "Undo changes" : "Edit"}
              </button>
            )}
            {(out.state === "failed" || (editable && !reach)) && (
              <button
                type="button"
                onClick={() =>
                  void navigator.clipboard
                    .writeText(text)
                    .catch(() => toastError("Could not copy the text"))
                }
              >
                Copy
              </button>
            )}
            <button
              type="button"
              disabled={busy}
              onClick={() => void run(settle(job.id, out.id))}
            >
              {editable ? "Don't send" : "It was sent"}
            </button>
          </div>
        )}
      </div>
    </div>
  );
}
