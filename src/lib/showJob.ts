import type { JobId } from "../ipc/jobs";
import { useFloorStore } from "../state/floorStore";
import { useJobStore } from "../state/jobStore";
import { useLayoutStore } from "../state/layoutStore";

/** Open a job's thread where this mode shows threads. */
export function showJob(id: JobId): void {
  const { mode, setAssistantOpen } = useLayoutStore.getState();
  if (mode === "floor") {
    useFloorStore.getState().openJob(id);
    return;
  }
  setAssistantOpen(true);
  useJobStore.setState({ wanted: id });
}
