/** In-memory state of the Floor: camera, viewport, open popover, modal and hover. */

import { create } from "zustand";

import type { JobTab } from "../components/jobs/JobThread";
import type { JobId } from "../ipc/jobs";
import type { ProcessId, ProjectId } from "../ipc/types";
import type {
  AgentModalRequest,
  Camera,
  FloorPopover,
  ScratchpadAgentModalRequest,
  Size,
} from "../lib/floor/types";
import { useAssistantStore } from "./assistantStore";

/** The front desk's popovers: the chat (bot), what needs you (+N) and the tray. */
export type DeskPopover = "chat" | "list" | "tray";

interface FloorData {
  camera: Camera;
  /** The last camera change should transition. */
  animate: boolean;
  viewport: Size;
  /** What the camera frames; `null` after a manual pan or zoom. */
  focus: "all" | ProjectId | null;
  popover: FloorPopover | null;
  /** The front desk's open popover; shares the one-popover rule with `popover`. */
  deskPopover: DeskPopover | null;
  /** The process whose terminal is open in the modal. */
  terminalId: ProcessId | null;
  /** The job whose thread is open. */
  jobId: JobId | null;
  /** The tab it opened on. */
  jobTab: JobTab;
  hoverDesk: ProcessId | null;
  agentModal: AgentModalRequest | null;
  scratchpadAgentModal: ScratchpadAgentModalRequest | null;
  /** FloorMap fitted all once; survives its remount (the Git board), so pan and zoom stay. */
  fitted: boolean;
  /** A pan, zoom or jump set the camera since the last reset; the first fit then stays away. */
  moved: boolean;
  /** Agents kept in view, in focus order. In memory only: ProcessIds change every run. */
  focused: ProcessId[];
}

export interface FloorState extends FloorData {
  setCamera: (
    camera: Camera,
    opts?: { focus?: "all" | ProjectId | null; animate?: boolean },
  ) => void;
  setViewport: (size: Size) => void;
  /** Open a popover, replacing the one that is open. */
  openPopover: (popover: FloorPopover) => void;
  setPopoverItem: (itemId: string | null) => void;
  closePopover: () => void;
  /** Open a front desk popover, closing any other popover. */
  openDesk: (desk: DeskPopover) => void;
  closeDesk: () => void;
  /** The bot, the +N and the tray: open, or close when open. */
  toggleDesk: (desk: DeskPopover) => void;
  /** Open a terminal in the modal; also closes the popovers. */
  openTerminal: (id: ProcessId) => void;
  closeTerminal: () => void;
  /** Open a job's thread; closes the popovers and the terminal. */
  openJob: (id: JobId, tab?: JobTab) => void;
  closeJob: () => void;
  setHoverDesk: (id: ProcessId | null) => void;
  /** Add to the focused agents, or remove when already there. */
  toggleFocus: (id: ProcessId) => void;
  unfocus: (id: ProcessId) => void;
  setAgentModal: (request: AgentModalRequest | null) => void;
  setScratchpadAgentModal: (
    request: ScratchpadAgentModalRequest | null,
  ) => void;
  /** Back to the defaults; Floor calls it on unmount. */
  reset: () => void;
}

const initial = (): FloorData => ({
  camera: { x: 0, y: 0, z: 1 },
  animate: false,
  viewport: { w: 0, h: 0 },
  focus: null,
  popover: null,
  deskPopover: null,
  terminalId: null,
  jobId: null,
  jobTab: "thread",
  hoverDesk: null,
  agentModal: null,
  scratchpadAgentModal: null,
  fitted: false,
  moved: false,
  focused: [],
});

export const useFloorStore = create<FloorState>((set) => ({
  ...initial(),
  setCamera: (camera, opts) =>
    set({
      camera,
      focus: opts?.focus ?? null,
      animate: opts?.animate ?? false,
      moved: true,
    }),
  setViewport: (viewport) => set({ viewport }),
  openPopover: (popover) => set({ popover, deskPopover: null }),
  setPopoverItem: (itemId) =>
    set((s) => (s.popover ? { popover: { ...s.popover, itemId } } : {})),
  closePopover: () => set({ popover: null }),
  openDesk: (deskPopover) => set({ deskPopover, popover: null }),
  closeDesk: () => set({ deskPopover: null }),
  toggleDesk: (desk) =>
    set((s) =>
      s.deskPopover === desk
        ? { deskPopover: null }
        : { deskPopover: desk, popover: null },
    ),
  openTerminal: (terminalId) => {
    useAssistantStore.getState().handleAgentOpened(terminalId);
    set({ terminalId, jobId: null, popover: null, deskPopover: null });
  },
  closeTerminal: () => set({ terminalId: null }),
  openJob: (jobId, jobTab = "thread") =>
    set({ jobId, jobTab, terminalId: null, popover: null, deskPopover: null }),
  closeJob: () => set({ jobId: null }),
  setHoverDesk: (hoverDesk) => set({ hoverDesk }),
  toggleFocus: (id) =>
    set((s) => ({
      focused: s.focused.includes(id)
        ? s.focused.filter((f) => f !== id)
        : [...s.focused, id],
    })),
  unfocus: (id) => set((s) => ({ focused: s.focused.filter((f) => f !== id) })),
  setAgentModal: (agentModal) => set({ agentModal }),
  setScratchpadAgentModal: (scratchpadAgentModal) =>
    set({ scratchpadAgentModal }),
  // Focus outlives a visit to the Floor (Floor resets on unmount).
  reset: () => set((s) => ({ ...initial(), focused: s.focused })),
}));
