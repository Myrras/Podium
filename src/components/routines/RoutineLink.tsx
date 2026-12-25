/** Which routine a job is a run of, with the way there while it exists. */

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
