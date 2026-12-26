/**
 * What an agent proposes to do with a routine: all of it, plain text, and the
 * only button that does it. It asks for exactly what is shown here (`draft.id`).
 */

import { useEffect, useState } from "react";

import { toIpcError } from "../../ipc/commands";
import type { JobId } from "../../ipc/jobs";
import {
  routineDraftAccept,
  routineDraftDismiss,
  type RoutineDraft,
  type RoutineFields,
} from "../../ipc/routines";
import {
  changesOf,
  DECIDE,
  draftAsks,
  foldersOf,
  type NamedFolder,
} from "../../lib/routines";
import { useProjectStore } from "../../state/projectStore";
import { useRoutineStore } from "../../state/routineStore";
import { Names, RoutineSummary } from "./RoutineSummary";
import styles from "./Routines.module.css";

/** A click meant for the card that was here before this one. */
const LOOK_FIRST_MS = 1000;

export function RoutineDraftCard({
  job,
  draft,
  justCame = false,
}: {
  job: JobId;
  draft: RoutineDraft;
  /** It appears while the user looks at the thread, maybe over another one. */
  justCame?: boolean;
}) {
  const { id, action, fields, before, tools, why } = draft;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [early, setEarly] = useState(justCame);
  useEffect(() => {
    const timer = setTimeout(() => setEarly(false), LOOK_FIRST_MS);
    return () => clearTimeout(timer);
  }, []);
  const off = busy || early;
  const whole = fields ?? before;
  const projects = useProjectStore((s) => s.projects);
  const others = [...projects, ...foldersOf([before?.place, fields?.place])];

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
      {fields && before && (
        <Changes before={before} after={fields} others={others} />
      )}
      {whole && (
        <div>
          {before && (
            <p className={styles.label}>
              {fields ? "All of it, once saved" : "This one"}
            </p>
          )}
          <RoutineSummary fields={whole} tools={tools} others={others} />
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
          disabled={off}
          onClick={() => void decide(routineDraftAccept(job, id))}
        >
          {DECIDE[action]}
        </button>
        {fields && (
          <button
            type="button"
            disabled={off}
            onClick={() => useRoutineStore.getState().show({ job })}
          >
            Change first
          </button>
        )}
        <button
          type="button"
          disabled={off}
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
  others,
}: {
  before: RoutineFields;
  after: RoutineFields;
  others: NamedFolder[];
}) {
  const { fields, added, gone } = changesOf(before, after, others);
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
