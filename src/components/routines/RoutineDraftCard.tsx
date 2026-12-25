/**
 * What an agent proposes to do with a routine: all of it, plain text, and the
 * only button that does it. It asks for exactly what is shown here (`draft.id`).
 */

import { useState } from "react";

import { toIpcError } from "../../ipc/commands";
import type { JobId } from "../../ipc/jobs";
import {
  routineDraftAccept,
  routineDraftDismiss,
  type RoutineDraft,
  type RoutineFields,
} from "../../ipc/routines";
import { changesOf, DECIDE, draftAsks } from "../../lib/routines";
import { useRoutineStore } from "../../state/routineStore";
import { Names, RoutineSummary } from "./RoutineSummary";
import styles from "./Routines.module.css";

export function RoutineDraftCard({
  job,
  draft,
}: {
  job: JobId;
  draft: RoutineDraft;
}) {
  const { id, action, fields, before, tools, why } = draft;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const whole = fields ?? before;

  async function decide(call: Promise<unknown>) {
    setBusy(true);
    setError("");
    try {
      // Accepted: stays disabled until the card is gone.
      await call;
    } catch (e) {
      setError(toIpcError(e).message);
      setBusy(false);
    }
  }

  return (
    <section
      className={styles.draft}
      aria-label={draftAsks(draft)}
      data-draft={id}
    >
      <h3 className={styles.draftHead}>{draftAsks(draft)}</h3>
      {why && (
        <div>
          <p className={styles.label}>The agent says</p>
          <p className={styles.said}>{why}</p>
        </div>
      )}
      {fields && before && <Changes before={before} after={fields} />}
      {whole && (
        <div>
          {before && (
            <p className={styles.label}>
              {fields ? "All of it, once saved" : "This one"}
            </p>
          )}
          <RoutineSummary fields={whole} tools={tools} />
        </div>
      )}
      {error && (
        <p className={styles.error} role="alert">
          {error}
        </p>
      )}
      <div className={styles.decide}>
        <button
          type="button"
          className={action === "remove" ? "danger" : "primary"}
          disabled={busy}
          onClick={() => void decide(routineDraftAccept(job, id))}
        >
          {DECIDE[action]}
        </button>
        {fields && (
          <button
            type="button"
            disabled={busy}
            onClick={() => useRoutineStore.getState().show({ job })}
          >
            Change first
          </button>
        )}
        <button
          type="button"
          disabled={busy}
          onClick={() => void decide(routineDraftDismiss(job, id))}
        >
          No
        </button>
      </div>
    </section>
  );
}

function Changes({
  before,
  after,
}: {
  before: RoutineFields;
  after: RoutineFields;
}) {
  const { fields, added, gone } = changesOf(before, after);
  return (
    <div>
      <p className={styles.label}>What changes</p>
      <dl className={styles.summary}>
        {fields.map(({ what, from, to }) => (
          <div key={what} className={styles.change}>
            <dt>{what}</dt>
            <dd className={styles.plain}>
              <del className={styles.was}>{from}</del>
              {to}
            </dd>
          </div>
        ))}
        {added.length > 0 && (
          <div className={styles.change}>
            <dt>May also use</dt>
            <dd>
              <Names names={added} />
            </dd>
          </div>
        )}
        {gone.length > 0 && (
          <div className={styles.change}>
            <dt>No longer uses</dt>
            <dd>
              <Names names={gone} />
            </dd>
          </div>
        )}
      </dl>
    </div>
  );
}
