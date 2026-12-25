/** Which routine a job is a run of, with the way there while it exists. */

import { useState } from "react";

import { toIpcError } from "../../ipc/commands";
import type { JobSummary } from "../../ipc/jobs";
import { useRoutineStore } from "../../state/routineStore";
import styles from "./Routines.module.css";

export function RoutineLink({
  routine: { id, name },
}: {
  routine: NonNullable<JobSummary["routine"]>;
}) {
  const exists = useRoutineStore((s) => s.routines.some((r) => r.id === id));
  if (!exists) return <>Routine {name}</>;
  return (
    <button
      type="button"
      className={styles.link}
      title={name}
      onClick={() => useRoutineStore.getState().show({ id })}
    >
      Routine {name}
    </button>
  );
}

/** Under the line that says what became of a proposal: one by hand can go now. */
export function MadeRoutine({
  routine,
}: {
  routine: NonNullable<JobSummary["routine"]>;
}) {
  const byHand = useRoutineStore((s) =>
    s.routines.some((r) => r.id === routine.id && r.schedule.type === "hand"),
  );
  const run = useRoutineStore((s) => s.run);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  async function start() {
    if (busy) return;
    setBusy(true);
    setError("");
    await run(routine.id).catch((e) => setError(toIpcError(e).message));
    setBusy(false);
  }

  return (
    <>
      <div className={styles.made}>
        <RoutineLink routine={routine} />
        {byHand && (
          <button
            type="button"
            aria-disabled={busy}
            aria-label={`Run ${routine.name} now`}
            onClick={() => void start()}
          >
            Run now
          </button>
        )}
      </div>
      {error && (
        <p className={styles.error} role="alert">
          {error}
        </p>
      )}
    </>
  );
}
