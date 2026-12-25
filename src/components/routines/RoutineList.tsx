/** Every routine: what runs when, and how the last time went. */

import { useState } from "react";

import { toIpcError } from "../../ipc/commands";
import type { Routine, RoutineId } from "../../ipc/routines";
import { formatRelativeTime } from "../../lib/dateFormat";
import {
  foldersOf,
  lastRun,
  nextLine,
  type NamedFolder,
  placeName,
  scheduleLine,
  wantsLook,
} from "../../lib/routines";
import { showJob } from "../../lib/showJob";
import { useDraftStore } from "../../state/draftStore";
import { useJobStore } from "../../state/jobStore";
import { useProjectStore } from "../../state/projectStore";
import { routineDraftKey, useRoutineStore } from "../../state/routineStore";
import settings from "../SettingsModal.module.css";
import { OutcomePill } from "./RoutineRuns";
import styles from "./Routines.module.css";

export function RoutineList({
  focus,
}: {
  /** The form the user comes back from. */
  focus?: RoutineId | "new";
}) {
  const routines = useRoutineStore((s) => s.routines);
  const loaded = useRoutineStore((s) => s.loaded);
  const problem = useRoutineStore((s) => s.problem);
  const load = useRoutineStore((s) => s.load);
  const show = useRoutineStore((s) => s.show);
  const typed = useDraftStore((s) => !!s[routineDraftKey("new")]);
  const projects = useProjectStore((s) => s.projects);
  const others = [...projects, ...foldersOf(routines.map((r) => r.place))];
  const gone =
    focus && focus !== "new" && !routines.some((r) => r.id === focus);

  return (
    <>
      <div className={styles.top}>
        <p className={styles.help}>
          A routine does the same job again and again, or when you press Run
          now, with only the tools you give it.
        </p>
        <button
          type="button"
          className="primary"
          autoFocus={focus === "new" || !!gone}
          onClick={() => show("new")}
        >
          {typed ? "Go on with the new one" : "New routine"}
        </button>
      </div>
      {problem && (
        <div className={settings.confirmBox} role="alert">
          <p className={styles.plain}>Could not load the routines: {problem}</p>
          <button type="button" onClick={() => void load()}>
            Try again
          </button>
        </div>
      )}
      {routines.length > 0 ? (
        <ul className={styles.cards} aria-label="Routines">
          {routines.map((r) => (
            <li key={r.id}>
              <Row routine={r} others={others} focus={r.id === focus} />
            </li>
          ))}
        </ul>
      ) : (
        !problem && (
          <p className={styles.empty}>
            {loaded ? "No routines yet." : "Loading…"}
          </p>
        )
      )}
    </>
  );
}

function Row({
  routine,
  others,
  focus,
}: {
  routine: Routine;
  others: NamedFolder[];
  focus: boolean;
}) {
  const { id, name, on, paused, nextRun, schedule } = routine;
  const show = useRoutineStore((s) => s.show);
  const setOn = useRoutineStore((s) => s.setOn);
  const run = useRoutineStore((s) => s.run);
  const typed = useDraftStore((s) => !!s[routineDraftKey(id)]);
  const last = lastRun(routine);
  const job = useJobStore((s) => (last?.job ? s.jobs[last.job] : undefined));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  async function attempt(call: () => Promise<void>) {
    if (busy) return;
    setBusy(true);
    setError("");
    try {
      await call();
    } catch (e) {
      setError(toIpcError(e).message);
    }
    setBusy(false);
  }

  const byHand = schedule.type === "hand";
  const next = byHand
    ? null
    : !on
      ? "Off"
      : paused
        ? "Paused: the assistant is off"
        : nextRun && `Next run ${nextLine(nextRun)}`;
  // Refused by the backend too; the button keeps the focus.
  const blocked =
    last?.outcome === "running"
      ? "It is running now"
      : last?.outcome === "needsYou"
        ? "It waits for you first"
        : undefined;

  return (
    <article className={styles.card} data-look={wantsLook(routine)}>
      <div className={styles.cardMain}>
        <h3 className={styles.heading}>
          <button
            type="button"
            className={styles.title}
            autoFocus={focus}
            onClick={() => show({ id })}
          >
            {name}
          </button>
        </h3>
        <p className={styles.meta}>
          {[placeName(routine.place, others), scheduleLine(schedule), next]
            .filter(Boolean)
            .join(" · ")}
        </p>
        <p className={`${styles.meta} ${styles.last}`}>
          {last ? (
            <>
              <OutcomePill outcome={last.outcome} />
              <span>
                {formatRelativeTime(last.at)}
                {last.why && ` · ${last.why}`}
              </span>
            </>
          ) : (
            "Has not run yet"
          )}
        </p>
        {typed && <p className={styles.meta}>Your change is not saved yet</p>}
        {error && (
          <p className={styles.error} role="alert">
            {error}
          </p>
        )}
      </div>
      <div className={styles.controls}>
        {job && last && ["needsYou", "running"].includes(last.outcome) && (
          <button
            type="button"
            aria-label={`Open the job of ${name}`}
            onClick={() => {
              useRoutineStore.getState().close();
              showJob(job.id);
            }}
          >
            Open job
          </button>
        )}
        <button
          type="button"
          aria-label={`Run ${name} now`}
          aria-disabled={!!blocked}
          title={blocked}
          onClick={() => {
            if (!blocked) void attempt(() => run(id));
          }}
        >
          Run now
        </button>
        {!byHand && (
          <button
            type="button"
            role="switch"
            aria-checked={on}
            aria-label={`Schedule of ${name}`}
            title={on ? "Switch off" : "Switch on"}
            className={settings.toggle}
            data-on={on ? "true" : "false"}
            onClick={() => void attempt(() => setOn(routine, !on))}
          />
        )}
      </div>
    </article>
  );
}
