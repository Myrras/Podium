import { useCallback, useEffect, useRef, useState } from "react";

import { toIpcError } from "../../ipc/commands";
import {
  routineInventory,
  type Inventory,
  type RoutinePlace,
} from "../../ipc/routines";

interface Asked {
  /** The place it is of. */
  key: string;
  inventory?: Inventory;
  error?: string;
  busy: boolean;
}

/** What a place has to give, asked again when the place changes. */
export function useInventory(place: RoutinePlace) {
  // As text, so a new object for the same place does not ask again.
  const key = JSON.stringify(place);
  /** Only an open project can be asked. */
  const closed = place.type === "project" && !place.id;
  const [asked, setAsked] = useState<Asked>({ key, busy: true });
  const latest = useRef(0);

  /** An answer still on its way is for a place that is no longer chosen. */
  const drop = useCallback(() => {
    latest.current++;
  }, []);

  const ask = useCallback(
    (fresh: boolean) => {
      const mine = ++latest.current;
      // What was there stays on screen while it is asked again.
      const keep = (s: Asked) => (s.key === key ? s.inventory : undefined);
      setAsked((s) => ({ key, inventory: keep(s), busy: true }));
      routineInventory(JSON.parse(key) as RoutinePlace, fresh)
        .then(
          (inventory) => ({ inventory }),
          (e) => ({ error: toIpcError(e).message }),
        )
        .then((got) => {
          if (mine !== latest.current) return;
          setAsked((s) => ({ key, inventory: keep(s), ...got, busy: false }));
        });
    },
    [key],
  );

  useEffect(() => {
    if (!closed) ask(false);
    return drop;
  }, [ask, closed, drop]);

  const { inventory, error, busy } =
    asked.key === key && !closed
      ? asked
      : { inventory: undefined, error: undefined, busy: !closed };
  return { inventory, error, busy, closed, ask };
}
