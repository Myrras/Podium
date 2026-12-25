/** The way to the routines: on the assistant's strip and on the front desk. */

import { wantsLook } from "../../lib/routines";
import { useRoutineStore } from "../../state/routineStore";
import { RoutineIcon } from "../icons";
import styles from "./Routines.module.css";

export function RoutinesButton() {
  const count = useRoutineStore((s) => s.routines.filter(wantsLook).length);
  return (
    <button
      type="button"
      className={`${styles.entry} ghost`}
      aria-label={
        count > 0
          ? `Routines, ${count} ${count === 1 ? "needs" : "need"} a look`
          : "Routines"
      }
      aria-haspopup="dialog"
      onClick={() => useRoutineStore.getState().show()}
    >
      <RoutineIcon />
      Routines
      {count > 0 && (
        <span className={styles.badge} aria-hidden>
          {count}
        </span>
      )}
    </button>
  );
}
