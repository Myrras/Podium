/**
 * Floor mode: the work island as a map of project rooms. Fills the island in
 * place of the sidebar and work area; App keeps every subscription mounted.
 */

import { useEffect, useLayoutEffect, useState } from "react";

import { isActive } from "../../lib/processStatus";
import { acquireTerminal, hasTerminal } from "../../lib/terminalRegistry";
import { readTerminalOptions } from "../../lib/terminalTheme";
import { useAgentActivityStore } from "../../state/agentActivityStore";
import { useFloorStore } from "../../state/floorStore";
import { useLayoutStore } from "../../state/layoutStore";
import { useProcessStore } from "../../state/processStore";
import { FloorAgentModals } from "./FloorAgentModals";
import { FloorBoardModal } from "./FloorBoardModal";
import { FloorHeader } from "./FloorHeader";
import { FloorMap } from "./FloorMap";
import { FloorPopovers } from "./FloorPopovers";
import { FloorStatusBar } from "./FloorStatusBar";
import { FloorTerminalModal } from "./FloorTerminalModal";
import { FloorWaypoints } from "./FloorWaypoints";
import { FrontDesk } from "./FrontDesk";
import { FrontDeskPopovers } from "./FrontDeskPopovers";
import { FocusBeacons } from "./FocusBeacons";
import { JobModal } from "./JobModal";
import styles from "./Floor.module.css";

export function Floor() {
  const toggleDesk = useFloorStore((s) => s.toggleDesk);

  useEffect(() => () => useFloorStore.getState().reset(), []);
  // A process that disappears drops out of the focus list. Here, not in the
  // store module: floorStore must not import processStore (import cycle).
  useEffect(() => {
    const prune = () => {
      const { focused } = useFloorStore.getState();
      const { processes } = useProcessStore.getState();
      const kept = focused.filter((id) => processes.some((p) => p.id === id));
      if (kept.length !== focused.length)
        useFloorStore.setState({ focused: kept });
    };
    prune();
    return useProcessStore.subscribe(prune);
  }, []);
  // Prompts are read off the xterm screen, and here only the modal opens one:
  // give each running process that depends on it an unopened terminal.
  useEffect(() => {
    const acquire = () => {
      const { details } = useAgentActivityStore.getState();
      for (const { id, kind, status } of useProcessStore.getState().processes) {
        // A terminal never reports its prompt; an agent that reports does.
        const needsScreen =
          kind.kind === "terminal" ||
          (kind.kind === "agent" && details[id]?.reported === false);
        if (needsScreen && isActive(status) && !hasTerminal(id))
          acquireTerminal(
            id,
            readTerminalOptions(),
            status.state === "running" &&
              Date.now() - Date.parse(status.since) < 5000,
          );
      }
    };
    acquire();
    const off = [
      useProcessStore.subscribe(acquire),
      useAgentActivityStore.subscribe(acquire),
    ];
    return () => off.forEach((f) => f());
  }, []);
  // A board or sub-agent left open in Project mode must not open over a fresh
  // floor: cleared before the first paint, with nothing mounted until then.
  const [ready, setReady] = useState(false);
  useLayoutEffect(() => {
    const layout = useLayoutStore.getState();
    layout.clearOpenBoard();
    layout.clearOpenSubagent();
    setReady(true);
  }, []);
  if (!ready) return null;

  return (
    <>
      <FloorHeader />
      <div className={styles.mapArea}>
        <FloorMap />
        <FloorWaypoints />
        <FrontDesk
          onOpenChat={() => toggleDesk("chat")}
          onOpenList={() => toggleDesk("list")}
        />
        <FocusBeacons />
      </div>
      <FloorStatusBar />
      <FloorPopovers />
      <FrontDeskPopovers />
      <FloorTerminalModal />
      <JobModal />
      <FloorBoardModal />
      <FloorAgentModals />
    </>
  );
}
