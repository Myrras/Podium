/**
 * The routines, over whichever mode is on: the list, or one routine's form in
 * its place. Esc in a form goes back to the list, there it closes the dialog.
 * The form of what an agent proposes goes back to that agent's job.
 */

import { useState } from "react";

import type { RoutineId } from "../../ipc/routines";
import { DECIDE, draftAsks } from "../../lib/routines";
import { useKeepFocus } from "../../lib/useKeepFocus";
import { useJobStore } from "../../state/jobStore";
import { useRoutineStore } from "../../state/routineStore";
import { Modal } from "../Modal";
import { RoutineForm } from "./RoutineForm";
import { RoutineList } from "./RoutineList";
import styles from "./Routines.module.css";

export function RoutinesModal() {
  const open = useRoutineStore((s) => s.open);
  const close = useRoutineStore((s) => s.close);
  return (
    <Modal open={open} title="Routines" onClose={close} width={760}>
      <Screen />
    </Modal>
  );
}

function Screen() {
  const at = useRoutineStore((s) => s.at);
  const show = useRoutineStore((s) => s.show);
  const close = useRoutineStore((s) => s.close);
  const routines = useRoutineStore((s) => s.routines);
  const loaded = useRoutineStore((s) => s.loaded);
  const [surfaceRef] = useKeepFocus();
  /** What the last form did, said on the list. */
  const [note, setNote] = useState("");
  /** The form the user came from: the focus goes back there. */
  const [last, setLast] = useState<RoutineId | "new">();

  const id = typeof at === "object" && "id" in at ? at.id : undefined;
  const job = typeof at === "object" && "job" in at ? at.job : undefined;
  const draft = useJobStore((s) => job && s.jobs[job]?.routineDraft);
  const routine = routines.find((r) => r.id === id);

  function back(said = "", to: RoutineId | "new" = id ?? "new") {
    if (job) return close();
    setNote(said);
    setLast(to);
    show("list");
  }

  return (
    <div
      ref={surfaceRef}
      className={styles.screen}
      tabIndex={-1}
      onKeyDown={(e) => {
        if (e.key !== "Escape" || at === "list") return;
        // Or the dialog closes too.
        e.stopPropagation();
        back();
      }}
    >
      {/* Always there, so what arrives in it is read out. */}
      <p className={styles.note} role="status">
        {at === "list" && note}
      </p>
      {at === "list" ? (
        <RoutineList focus={last} />
      ) : job && draft && draft.fields ? (
        <>
          <p className={styles.help}>
            {`${draftAsks(draft)} Nothing happens until you press ${DECIDE[draft.action]}.`}
          </p>
          <RoutineForm
            key={draft.id}
            proposal={{ job, draft, fields: draft.fields }}
            onBack={back}
          />
        </>
      ) : job || (id && !routine) ? (
        <>
          <button
            type="button"
            className={`${styles.back} ghost`}
            onClick={() => back()}
          >
            ← Back
          </button>
          <p className={styles.help}>
            {job
              ? "This proposal is no longer open."
              : loaded
                ? "This routine is no longer there."
                : "Loading…"}
          </p>
        </>
      ) : (
        <RoutineForm key={id ?? "new"} routine={routine} onBack={back} />
      )}
    </div>
  );
}
