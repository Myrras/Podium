import type { ProjectInfo } from "../../ipc/types";
import { useAssistantStore } from "../../state/assistantStore";
import { useFloorStore } from "../../state/floorStore";
import { useProjectStore } from "../../state/projectStore";
import { setSelectedProject } from "../selection";

/**
 * The + on a nameplate: points the front desk's job line at the project when
 * the assistant is on, else (or with Cmd/Ctrl held) opens the New agent screen.
 */
export function startAgentIn(
  project: ProjectInfo,
  e: { metaKey: boolean; ctrlKey: boolean },
): void {
  useProjectStore.getState().setActiveProject(project.id);
  const ask = !e.metaKey && !e.ctrlKey && useAssistantStore.getState().enabled;
  if (ask) {
    setSelectedProject(project.id);
    useAssistantStore.getState().requestFocus();
  } else {
    useFloorStore.getState().setAgentModal({ projectId: project.id });
  }
}
